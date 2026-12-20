//! The local HTTP API the window talks to. It listens on 127.0.0.1 only and
//! answers only requests that carry the session cookie handed to the window.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::anyhow;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::config::{ConfigStore, Preferences, vault_root};
use crate::crypto::{BlobReader, KdfParams};
use crate::exporter::Exporter;
use crate::grants::{GrantKind, Grants};
use crate::importer::{ImportProgress, Importer};
use crate::index::{IndexError, Node, NodeId};
use crate::journal;
use crate::range::{self, RangeRequest};
use crate::task::Task;
use crate::vault::{FileInfo, MIN_PASSWORD_CHARS, Vault, VaultError};

const SESSION_COOKIE: &str = "fortress_session";
const LAUNCH_PATH: &str = "/launch";
const MAX_RANGE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_THUMBNAIL_UPLOAD: usize = 4 * 1024 * 1024;
const PAGE_POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' blob:; media-src 'self'; connect-src 'self'; frame-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
const INDEX_HTML: &str = include_str!("../web/index.html");
const HTML_TAG: &str = "<html lang=\"en\">";
/// The app version and the commit it was built from, shown on the lock screen and in Settings.
const VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (",
    env!("FORTRESS_COMMIT"),
    ")"
);
const APP_CSS: &str = include_str!("../web/app.css");
const FAVICON: &str = include_str!("../assets/logo.svg");
const JAVASCRIPT: &str = "text/javascript; charset=utf-8";
const PDF: &str = "application/pdf";
const FILE_POLICY: &str = "sandbox; default-src 'none'";
// Chromium's PDF viewer refuses sandboxed documents, so a PDF may only be framed by the page.
const PDF_POLICY: &str = "frame-ancestors 'self'";
/// Past the auto-lock delay, so the page's own timer and its heartbeat always act first.
const ABANDON_GRACE: Duration = Duration::from_mins(1);
const ABANDON_CHECK: Duration = Duration::from_secs(15);

/// The compiled UI modules (`npm run build` writes them to web/dist).
macro_rules! scripts {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("../web/dist/", $name)))),*]
    };
}

const SCRIPTS: &[(&str, &str)] = scripts!(
    "api.js",
    "browser.js",
    "dialogs.js",
    "dom.js",
    "drag.js",
    "grid.js",
    "idle.js",
    "imports.js",
    "main.js",
    "markdown.js",
    "menu.js",
    "model.js",
    "navigation.js",
    "onboarding.js",
    "onedrive.js",
    "password.js",
    "preferences.js",
    "recovery.js",
    "schema.js",
    "security.js",
    "settings.js",
    "shortcuts.js",
    "sidebar.js",
    "sort.js",
    "theme.js",
    "thumbs.js",
    "toast.js",
    "vaultcare.js",
    "undo.js",
    "version.js",
    "viewer.js",
    "zoom.js",
);

/// Applies screen-capture protection to the window, from any thread.
pub type ProtectWindow = Box<dyn Fn(bool) + Send + Sync>;

pub struct Settings {
    pub token: String,
    pub host: String,
    pub config: ConfigStore,
    pub default_location: PathBuf,
    pub kdf: KdfParams,
    pub vault_path: Option<PathBuf>,
    pub preferences: Preferences,
    pub grants: Grants,
    pub protect_window: ProtectWindow,
    /// Where `OneDrive` syncs on this PC, so the page can warn about a vault or import there.
    pub one_drive_folders: Vec<String>,
}

struct Shared {
    token: String,
    host: String,
    config: ConfigStore,
    default_location: PathBuf,
    kdf: KdfParams,
    vault: RwLock<Option<Arc<Vault>>>,
    preferences: RwLock<Preferences>,
    grants: Grants,
    importer: Importer,
    exporter: Exporter,
    checker: Task,
    backup: Task,
    protect_window: ProtectWindow,
    one_drive_folders: Vec<String>,
    /// When the window last made an authenticated request.
    last_request: Mutex<Instant>,
}

#[derive(Clone)]
pub struct AppState(Arc<Shared>);

impl AppState {
    pub fn new(settings: Settings) -> Self {
        let vault = settings
            .vault_path
            .map(|path| Arc::new(Vault::new(path, settings.kdf)));
        Self(Arc::new(Shared {
            token: settings.token,
            host: settings.host,
            config: settings.config,
            default_location: settings.default_location,
            kdf: settings.kdf,
            vault: RwLock::new(vault),
            preferences: RwLock::new(settings.preferences),
            grants: settings.grants,
            importer: Importer::default(),
            exporter: Exporter::default(),
            checker: Task::new("check"),
            backup: Task::new("backup"),
            protect_window: settings.protect_window,
            one_drive_folders: settings.one_drive_folders,
            last_request: Mutex::new(Instant::now()),
        }))
    }

    fn record_request(&self, at: Instant) {
        match self.0.last_request.lock() {
            Ok(mut last) => *last = at,
            Err(_) => journal::error("request clock lock poisoned"),
        }
    }

    /// Locks the vault once the window has been silent past the auto-lock delay, so a hung or
    /// crashed page cannot keep it open. Never during an import, export, check or backup.
    fn lock_if_abandoned(&self, now: Instant) -> Result<bool, ApiError> {
        let last = *self
            .0
            .last_request
            .lock()
            .map_err(|_| internal("request clock lock poisoned"))?;
        let limit = self.preferences()?.auto_lock_minutes.delay() + ABANDON_GRACE;
        if now.saturating_duration_since(last) < limit {
            return Ok(false);
        }
        match self.ensure_idle() {
            Err(ApiError(VaultError::Rejected(_))) => return Ok(false),
            other => other?,
        }
        let vault = match self.vault() {
            Err(ApiError(VaultError::NotInitialized)) => return Ok(false),
            other => other?,
        };
        if !vault.is_unlocked()? {
            return Ok(false);
        }
        vault.lock()?;
        Ok(true)
    }

    fn preferences(&self) -> Result<Preferences, ApiError> {
        Ok(*self
            .0
            .preferences
            .read()
            .map_err(|_| internal("preferences lock poisoned"))?)
    }

    fn vault(&self) -> Result<Arc<Vault>, ApiError> {
        let current = self
            .0
            .vault
            .read()
            .map_err(|_| internal("vault slot lock poisoned"))?;
        current.clone().ok_or(ApiError(VaultError::NotInitialized))
    }

    /// Locking or switching vaults mid-job would stop it halfway, or leave the key in memory.
    fn ensure_idle(&self) -> Result<(), ApiError> {
        let busy = if self.0.importer.is_running()? {
            "import"
        } else if self.0.exporter.is_running()? {
            "export"
        } else if self.0.checker.is_running()? {
            "check"
        } else if self.0.backup.is_running()? {
            "backup"
        } else {
            return Ok(());
        };
        Err(ApiError(VaultError::Rejected(format!(
            "Wait for the {busy} to finish first."
        ))))
    }

    /// Locks the previous vault, so its key leaves memory, before showing the new one.
    fn replace_vault(&self, vault: Vault) -> Result<(), ApiError> {
        let mut slot = self
            .0
            .vault
            .write()
            .map_err(|_| internal("vault slot lock poisoned"))?;
        if let Some(previous) = slot.as_ref() {
            previous.lock()?;
        }
        *slot = Some(Arc::new(vault));
        Ok(())
    }
}

fn internal(message: &str) -> ApiError {
    ApiError(VaultError::Internal(anyhow!(message.to_owned())))
}

pub struct ApiError(VaultError);

impl From<VaultError> for ApiError {
    fn from(error: VaultError) -> Self {
        Self(error)
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        Self(VaultError::Internal(error))
    }
}

#[derive(Serialize)]
struct ErrorBody {
    error: String,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            VaultError::Index(IndexError::NotFound) => StatusCode::NOT_FOUND,
            VaultError::NotInitialized
            | VaultError::AlreadyInitialized
            | VaultError::Index(IndexError::NameTaken(_)) => StatusCode::CONFLICT,
            VaultError::Locked => StatusCode::LOCKED,
            VaultError::WrongPassword => StatusCode::UNAUTHORIZED,
            VaultError::WeakPassword | VaultError::Rejected(_) | VaultError::Index(_) => {
                StatusCode::BAD_REQUEST
            }
            VaultError::Internal(error) => {
                journal::error(&format!("{error:#}"));
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(ErrorBody {
                        error: "Something went wrong inside Fortress.".to_owned(),
                    }),
                )
                    .into_response();
            }
        };
        (
            status,
            Json(ErrorBody {
                error: self.0.to_string(),
            }),
        )
            .into_response()
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, VaultError> + Send + 'static,
) -> Result<T, ApiError> {
    let outcome = tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| ApiError(VaultError::Internal(anyhow!("worker failed: {error}"))))?;
    Ok(outcome?)
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0_u8, |difference, (a, b)| difference | (a ^ b))
            == 0
}

fn session_cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(SESSION_COOKIE)?.strip_prefix('='))
}

/// Runs for the life of the app on its own thread.
pub fn watch_for_abandonment(state: &AppState) {
    loop {
        thread::sleep(ABANDON_CHECK);
        match state.lock_if_abandoned(Instant::now()) {
            Ok(true) => journal::error("vault locked: the window stopped calling"),
            Ok(false) => {}
            Err(error) => journal::error(&format!("abandon check failed: {}", error.0)),
        }
    }
}

fn has_session(state: &AppState, headers: &HeaderMap) -> bool {
    session_cookie(headers)
        .is_some_and(|cookie| constant_time_eq(cookie.as_bytes(), state.0.token.as_bytes()))
}

/// Rejects other hosts (DNS rebinding) and any request without the session cookie.
async fn guard(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let mut response = if let Some(rejected) = rejection(&state, &request) {
        rejected
    } else {
        if has_session(&state, request.headers()) {
            state.record_request(Instant::now());
        }
        next.run(request).await
    };
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn rejection(state: &AppState, request: &Request) -> Option<Response> {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    if host != Some(state.0.host.as_str()) {
        return Some(StatusCode::FORBIDDEN.into_response());
    }
    if request.uri().path() != LAUNCH_PATH && !has_session(state, request.headers()) {
        let message = "Open Fortress from its own window.";
        return Some((StatusCode::UNAUTHORIZED, message).into_response());
    }
    None
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route(
            "/app.css",
            get(|| async { static_asset("text/css; charset=utf-8", APP_CSS) }),
        )
        .route("/js/{name}", get(script))
        .route(
            "/favicon.svg",
            get(|| async { static_asset("image/svg+xml", FAVICON) }),
        )
        .route(LAUNCH_PATH, get(launch))
        .route("/api/status", get(status))
        .route(
            "/api/preferences",
            get(read_preferences).put(store_preferences),
        )
        .route("/api/pick", post(pick))
        .route("/api/setup", post(setup))
        .route("/api/open", post(open_existing))
        .route("/api/unlock", post(unlock))
        .route("/api/password", post(change_password))
        .route("/api/recovery-key", post(replace_recovery_key))
        .route("/api/recover", post(recover))
        .route("/api/lock", post(lock))
        .route("/api/nodes", get(list_nodes))
        .route("/api/folders", post(create_folder))
        .route("/api/nodes/{id}/rename", post(rename))
        .route("/api/move", post(move_nodes))
        .route("/api/trash", post(trash_nodes))
        .route("/api/restore", post(restore_nodes))
        .route("/api/purge", post(purge_nodes))
        .route("/api/import", get(import_progress).post(start_import))
        .route("/api/export", get(export_progress).post(start_export))
        .route("/api/check", get(check_progress).post(start_check))
        .route("/api/backup", get(backup_progress).post(start_backup))
        .route("/api/files/{id}", get(read_file))
        .route(
            "/api/thumbs/{id}",
            get(read_thumbnail)
                .put(store_thumbnail)
                .layer(DefaultBodyLimit::max(MAX_THUMBNAIL_UPLOAD)),
        )
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state)
}

fn find_script(name: &str) -> Option<&'static str> {
    SCRIPTS
        .iter()
        .find_map(|(file, body)| (*file == name).then_some(*body))
}

async fn script(Path(name): Path<String>) -> Response {
    match find_script(&name) {
        Some(body) => static_asset(JAVASCRIPT, body),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn static_asset(content_type: &'static str, body: impl IntoResponse) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CONTENT_SECURITY_POLICY, PAGE_POLICY),
        ],
        body,
    )
        .into_response()
}

/// The saved theme and the version are set on `<html>` here: the CSP forbids an inline script.
fn themed_index(preferences: Preferences) -> String {
    INDEX_HTML.replacen(
        HTML_TAG,
        &format!(
            "<html lang=\"en\" data-theme=\"{}\" data-version=\"{VERSION}\">",
            preferences.theme.name()
        ),
        1,
    )
}

async fn index(State(state): State<AppState>) -> Result<Response, ApiError> {
    let page = themed_index(state.preferences()?);
    Ok(static_asset("text/html; charset=utf-8", page))
}

async fn read_preferences(State(state): State<AppState>) -> Result<Json<Preferences>, ApiError> {
    Ok(Json(state.preferences()?))
}

/// Parsed by hand: axum answers 422 to a well-formed body with a bad value, and this API uses 400.
fn parse_preferences(body: &[u8]) -> Result<Preferences, ApiError> {
    serde_json::from_slice(body).map_err(|_| {
        ApiError(VaultError::Rejected(
            "Those preferences are not valid.".to_owned(),
        ))
    })
}

async fn store_preferences(
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<Preferences>, ApiError> {
    let preferences = parse_preferences(&body)?;
    // One lock over file, memory and window, so concurrent saves cannot end up disagreeing.
    let mut current = state
        .0
        .preferences
        .write()
        .map_err(|_| internal("preferences lock poisoned"))?;
    state
        .0
        .config
        .update(|config| config.preferences = preferences)?;
    *current = preferences;
    (state.0.protect_window)(preferences.content_protection);
    drop(current);
    Ok(Json(preferences))
}

#[derive(Deserialize)]
struct LaunchQuery {
    token: String,
}

async fn launch(State(state): State<AppState>, Query(query): Query<LaunchQuery>) -> Response {
    if !constant_time_eq(query.token.as_bytes(), state.0.token.as_bytes()) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let cookie = format!(
        "{SESSION_COOKIE}={}; HttpOnly; SameSite=Strict; Path=/",
        state.0.token
    );
    (
        StatusCode::SEE_OTHER,
        [
            (header::SET_COOKIE, cookie),
            (header::LOCATION, "/".to_owned()),
        ],
    )
        .into_response()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    vault_path: Option<String>,
    default_location: String,
    initialized: bool,
    unlocked: bool,
    min_password_length: usize,
    has_recovery_key: bool,
    /// Only known while unlocked.
    stale_backup: Option<String>,
    one_drive_folders: Vec<String>,
}

/// `vault.json.bak` while it still opens with secrets the vault no longer uses.
fn stale_backup_of(vault: &Vault) -> Result<Option<String>, VaultError> {
    Ok(vault.stale_header_copy()?.as_deref().map(as_text))
}

fn as_text(path: &std::path::Path) -> String {
    path.display().to_string()
}

async fn status(State(state): State<AppState>) -> Result<Json<Status>, ApiError> {
    let vault = state.vault().ok();
    let unlocked = match &vault {
        Some(vault) => vault.is_unlocked()?,
        None => false,
    };
    // Read only once unlocked: the lock screen must show even with a damaged header.
    let (has_recovery_key, stale_backup) = match &vault {
        Some(vault) if unlocked => (vault.has_recovery_key()?, stale_backup_of(vault)?),
        _ => (false, None),
    };
    Ok(Json(Status {
        vault_path: vault
            .as_ref()
            .map(|vault| vault.root().display().to_string()),
        default_location: state.0.default_location.display().to_string(),
        initialized: vault.as_ref().is_some_and(|vault| vault.is_initialized()),
        unlocked,
        min_password_length: MIN_PASSWORD_CHARS,
        has_recovery_key,
        stale_backup,
        one_drive_folders: state.0.one_drive_folders.clone(),
    }))
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum PickMode {
    Files,
    Folders,
    Location,
    Export,
    Backup,
}

#[derive(Deserialize)]
struct PickRequest {
    mode: PickMode,
}

fn show_picker(mode: PickMode) -> Vec<PathBuf> {
    let dialog = rfd::FileDialog::new();
    match mode {
        PickMode::Files => dialog.set_title("Import Files").pick_files(),
        PickMode::Folders => dialog.set_title("Import Folders").pick_folders(),
        PickMode::Location => dialog
            .set_title("Choose a Folder")
            .pick_folder()
            .map(|folder| vec![folder]),
        PickMode::Export => dialog
            .set_title("Export To")
            .pick_folder()
            .map(|folder| vec![folder]),
        PickMode::Backup => dialog
            .set_title("Back Up To")
            .pick_folder()
            .map(|folder| vec![folder]),
    }
    .unwrap_or_default()
}

/// Shows a native dialog; whatever the user picks may then be imported, used as a location,
/// exported to or backed up to.
async fn pick(
    State(state): State<AppState>,
    Json(request): Json<PickRequest>,
) -> Result<Json<Vec<String>>, ApiError> {
    let mode = request.mode;
    let kind = match mode {
        PickMode::Location => GrantKind::Location,
        PickMode::Export => GrantKind::Export,
        PickMode::Backup => GrantKind::Backup,
        PickMode::Files | PickMode::Folders => GrantKind::Import,
    };
    let picked = blocking(move || Ok(show_picker(mode))).await?;
    let usable: Vec<PathBuf> = picked
        .into_iter()
        .filter(|path| path.to_str().is_some())
        .collect();
    state.0.grants.allow(kind, usable.iter().cloned())?;
    Ok(Json(
        usable
            .iter()
            .filter_map(|path| path.to_str().map(str::to_owned))
            .collect(),
    ))
}

fn require_granted(state: &AppState, path: &std::path::Path) -> Result<(), ApiError> {
    if *path == state.0.default_location || state.0.grants.contains(GrantKind::Location, path)? {
        Ok(())
    } else {
        Err(ApiError(VaultError::Rejected(
            "Choose the folder with the folder picker.".to_owned(),
        )))
    }
}

#[derive(Deserialize)]
struct SetupRequest {
    location: String,
    password: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RecoveryKeyReply<'a> {
    recovery_key: &'a str,
}

/// `stale_backup` names a `vault.json.bak` that still opens with the previous recovery key.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReplacedKeyReply<'a> {
    recovery_key: &'a str,
    stale_backup: Option<String>,
}

/// Serialized from the borrowed key, so no unwiped copy is made before the body itself.
/// The guard marks it `no-store` like every response.
fn recovery_key_response(reply: &impl Serialize) -> Result<Response, ApiError> {
    let body = serde_json::to_vec(reply).map_err(|error| ApiError(error.into()))?;
    Ok(([(header::CONTENT_TYPE, "application/json")], body).into_response())
}

/// Answers with the new vault's recovery key, which is shown once.
async fn setup(
    State(state): State<AppState>,
    Json(request): Json<SetupRequest>,
) -> Result<Response, ApiError> {
    let password = Zeroizing::new(request.password);
    let location = PathBuf::from(request.location);
    require_granted(&state, &location)?;
    state.ensure_idle()?;
    let vault = Vault::new(vault_root(&location), state.0.kdf);
    let (vault, recovery_key) =
        blocking(move || vault.create(&password).map(|key| (vault, key))).await?;
    let root = vault.root().to_path_buf();
    state
        .0
        .config
        .update(|config| config.vault_path = Some(root))?;
    state.replace_vault(vault)?;
    recovery_key_response(&RecoveryKeyReply {
        recovery_key: &recovery_key,
    })
}

#[derive(Deserialize)]
struct OpenRequest {
    path: String,
}

async fn open_existing(
    State(state): State<AppState>,
    Json(request): Json<OpenRequest>,
) -> Result<Json<Status>, ApiError> {
    let picked = PathBuf::from(request.path);
    require_granted(&state, &picked)?;
    state.ensure_idle()?;
    // The user may pick the vault folder itself or the folder that holds it.
    let path = [picked.clone(), vault_root(&picked)]
        .into_iter()
        .find(|candidate| Vault::exists_at(candidate))
        .ok_or_else(|| {
            ApiError(VaultError::Rejected(
                "There is no Fortress vault in that folder.".to_owned(),
            ))
        })?;
    let saved = path.clone();
    state
        .0
        .config
        .update(|config| config.vault_path = Some(saved))?;
    state.replace_vault(Vault::new(path, state.0.kdf))?;
    status(State(state)).await
}

#[derive(Deserialize)]
struct PasswordRequest {
    password: String,
}

async fn unlock(
    State(state): State<AppState>,
    Json(request): Json<PasswordRequest>,
) -> Result<StatusCode, ApiError> {
    let password = Zeroizing::new(request.password);
    let vault = state.vault()?;
    blocking(move || vault.unlock(&password)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ChangePasswordRequest {
    current: String,
    password: String,
}

/// `stale_backup` names a `vault.json.bak` that still opens with the previous password.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PasswordReply {
    stale_backup: Option<String>,
}

async fn change_password(
    State(state): State<AppState>,
    Json(request): Json<ChangePasswordRequest>,
) -> Result<Json<PasswordReply>, ApiError> {
    let current = Zeroizing::new(request.current);
    let password = Zeroizing::new(request.password);
    let vault = state.vault()?;
    let stale_copy = blocking(move || vault.change_password(&current, &password)).await?;
    Ok(Json(PasswordReply {
        stale_backup: stale_copy.as_deref().map(as_text),
    }))
}

async fn replace_recovery_key(
    State(state): State<AppState>,
    Json(request): Json<PasswordRequest>,
) -> Result<Response, ApiError> {
    let password = Zeroizing::new(request.password);
    let vault = state.vault()?;
    let (recovery_key, stale_copy) =
        blocking(move || vault.replace_recovery_key(&password)).await?;
    recovery_key_response(&ReplacedKeyReply {
        recovery_key: &recovery_key,
        stale_backup: stale_copy.as_deref().map(as_text),
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecoverRequest {
    recovery_key: String,
    password: String,
}

/// Sets a new password with the recovery key; the window then unlocks with that password.
async fn recover(
    State(state): State<AppState>,
    Json(request): Json<RecoverRequest>,
) -> Result<StatusCode, ApiError> {
    let recovery_key = Zeroizing::new(request.recovery_key);
    let password = Zeroizing::new(request.password);
    let vault = state.vault()?;
    blocking(move || vault.recover_password(&recovery_key, &password)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn lock(State(state): State<AppState>) -> Result<StatusCode, ApiError> {
    state.ensure_idle()?;
    state.vault()?.lock()?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_nodes(State(state): State<AppState>) -> Result<Json<Vec<Node>>, ApiError> {
    Ok(Json(state.vault()?.nodes()?))
}

#[derive(Deserialize)]
struct CreateFolderRequest {
    parent: Option<NodeId>,
    name: String,
}

async fn create_folder(
    State(state): State<AppState>,
    Json(request): Json<CreateFolderRequest>,
) -> Result<Json<Node>, ApiError> {
    let vault = state.vault()?;
    Ok(Json(
        blocking(move || vault.create_folder(request.parent.as_ref(), &request.name)).await?,
    ))
}

#[derive(Deserialize)]
struct RenameRequest {
    name: String,
}

async fn rename(
    State(state): State<AppState>,
    Path(id): Path<NodeId>,
    Json(request): Json<RenameRequest>,
) -> Result<Json<Node>, ApiError> {
    let vault = state.vault()?;
    Ok(Json(
        blocking(move || vault.rename(&id, &request.name)).await?,
    ))
}

#[derive(Deserialize)]
struct MoveRequest {
    ids: Vec<NodeId>,
    parent: Option<NodeId>,
}

async fn move_nodes(
    State(state): State<AppState>,
    Json(request): Json<MoveRequest>,
) -> Result<StatusCode, ApiError> {
    let vault = state.vault()?;
    blocking(move || vault.move_nodes(&request.ids, request.parent.as_ref())).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ItemsRequest {
    ids: Vec<NodeId>,
}

type ItemsChange = fn(&Vault, &[NodeId]) -> Result<(), VaultError>;

async fn change_items(
    state: &AppState,
    request: ItemsRequest,
    change: ItemsChange,
) -> Result<StatusCode, ApiError> {
    let vault = state.vault()?;
    blocking(move || change(&vault, &request.ids)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn trash_nodes(
    State(state): State<AppState>,
    Json(request): Json<ItemsRequest>,
) -> Result<StatusCode, ApiError> {
    change_items(&state, request, Vault::trash).await
}

async fn restore_nodes(
    State(state): State<AppState>,
    Json(request): Json<ItemsRequest>,
) -> Result<StatusCode, ApiError> {
    change_items(&state, request, Vault::restore).await
}

async fn purge_nodes(
    State(state): State<AppState>,
    Json(request): Json<ItemsRequest>,
) -> Result<StatusCode, ApiError> {
    change_items(&state, request, Vault::purge).await
}

#[derive(Deserialize)]
struct ImportRequest {
    parent: Option<NodeId>,
    paths: Vec<String>,
}

async fn start_import(
    State(state): State<AppState>,
    Json(request): Json<ImportRequest>,
) -> Result<Json<ImportProgress>, ApiError> {
    let vault = state.vault()?;
    if !vault.is_unlocked()? {
        return Err(ApiError(VaultError::Locked));
    }
    let paths: Vec<PathBuf> = request.paths.into_iter().map(PathBuf::from).collect();
    if !state.0.grants.take_all(GrantKind::Import, &paths)? {
        return Err(ApiError(VaultError::Rejected(
            "Fortress only imports items you dropped on its window or picked.".to_owned(),
        )));
    }
    state
        .0
        .importer
        .enqueue(&vault, request.parent.as_ref(), paths)?;
    Ok(Json(state.0.importer.progress()?))
}

async fn import_progress(State(state): State<AppState>) -> Result<Json<ImportProgress>, ApiError> {
    Ok(Json(state.0.importer.progress()?))
}

#[derive(Deserialize)]
struct ExportRequest {
    ids: Vec<NodeId>,
    destination: String,
}

/// Writes unencrypted copies, so only into a folder the user picked for that in a native dialog.
async fn start_export(
    State(state): State<AppState>,
    Json(request): Json<ExportRequest>,
) -> Result<Json<ImportProgress>, ApiError> {
    let vault = state.vault()?;
    if !vault.is_unlocked()? {
        return Err(ApiError(VaultError::Locked));
    }
    let destination = PathBuf::from(request.destination);
    if !state
        .0
        .grants
        .take_all(GrantKind::Export, std::slice::from_ref(&destination))?
    {
        return Err(ApiError(VaultError::Rejected(
            "Choose the export folder with the folder picker.".to_owned(),
        )));
    }
    let exporter = state.0.exporter.clone();
    blocking(move || exporter.enqueue(&vault, &request.ids, destination)).await?;
    Ok(Json(state.0.exporter.progress()?))
}

async fn export_progress(State(state): State<AppState>) -> Result<Json<ImportProgress>, ApiError> {
    Ok(Json(state.0.exporter.progress()?))
}

fn unlocked_vault(state: &AppState) -> Result<Arc<Vault>, ApiError> {
    let vault = state.vault()?;
    if !vault.is_unlocked()? {
        return Err(ApiError(VaultError::Locked));
    }
    Ok(vault)
}

/// Decrypts every file on a worker thread and reports what is damaged; it changes nothing.
async fn start_check(State(state): State<AppState>) -> Result<Json<ImportProgress>, ApiError> {
    let vault = unlocked_vault(&state)?;
    state.0.checker.start(move |task| vault.check(task))?;
    Ok(Json(state.0.checker.progress()?))
}

async fn check_progress(State(state): State<AppState>) -> Result<Json<ImportProgress>, ApiError> {
    Ok(Json(state.0.checker.progress()?))
}

#[derive(Deserialize)]
struct BackupRequest {
    destination: String,
}

/// Mirrors the vault into a folder the user picked for that in a native dialog: the mirror
/// removes files there, so no other path is accepted.
async fn start_backup(
    State(state): State<AppState>,
    Json(request): Json<BackupRequest>,
) -> Result<Json<ImportProgress>, ApiError> {
    let vault = unlocked_vault(&state)?;
    let destination = PathBuf::from(request.destination);
    if !state
        .0
        .grants
        .take_all(GrantKind::Backup, std::slice::from_ref(&destination))?
    {
        return Err(ApiError(VaultError::Rejected(
            "Choose the backup folder with the folder picker.".to_owned(),
        )));
    }
    let checked = Arc::clone(&vault);
    let target = blocking(move || checked.backup_target(&destination)).await?;
    state
        .0
        .backup
        .start(move |task| vault.back_up(&target, task))?;
    Ok(Json(state.0.backup.progress()?))
}

async fn backup_progress(State(state): State<AppState>) -> Result<Json<ImportProgress>, ApiError> {
    Ok(Json(state.0.backup.progress()?))
}

/// Media and PDF keep their type; text is shown as plain text; anything else
/// (HTML, SVG, scripts) is served as opaque bytes so it can never run here.
fn safe_content_type(mime: &str) -> String {
    let media = (mime.starts_with("image/") && mime != "image/svg+xml")
        || mime.starts_with("video/")
        || mime.starts_with("audio/")
        || mime == PDF;
    if media {
        mime.to_owned()
    } else if mime.starts_with("text/") {
        "text/plain; charset=utf-8".to_owned()
    } else {
        "application/octet-stream".to_owned()
    }
}

/// RFC 5987 encoding for a download file name.
fn content_disposition(name: &str) -> String {
    let encoded: String = name
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect();
    format!("attachment; filename*=UTF-8''{encoded}")
}

#[derive(Deserialize)]
struct FileQuery {
    #[serde(default)]
    download: bool,
}

async fn read_file(
    State(state): State<AppState>,
    Path(id): Path<NodeId>,
    Query(query): Query<FileQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let vault = state.vault()?;
    let (reader, info) = blocking(move || vault.open_file(&id)).await?;
    let range = headers
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
        .map_or(RangeRequest::Full, |value| range::parse(value, info.size));
    let mut response = match range {
        RangeRequest::Full => full_response(reader, info.size),
        RangeRequest::Partial { start, end } => {
            partial_response(reader, info.size, start, end).await?
        }
        RangeRequest::Unsatisfiable => (
            StatusCode::RANGE_NOT_SATISFIABLE,
            [(header::CONTENT_RANGE, format!("bytes */{}", info.size))],
        )
            .into_response(),
    };
    add_file_headers(response.headers_mut(), &info, query.download)?;
    Ok(response)
}

fn add_file_headers(
    headers: &mut HeaderMap,
    info: &FileInfo,
    download: bool,
) -> Result<(), ApiError> {
    let invalid = |_| internal("invalid response header");
    let content_type = safe_content_type(&info.mime);
    let policy = if content_type == PDF {
        PDF_POLICY
    } else {
        FILE_POLICY
    };
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&content_type).map_err(invalid)?,
    );
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(policy),
    );
    if download {
        headers.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_str(&content_disposition(&info.name)).map_err(invalid)?,
        );
    }
    Ok(())
}

async fn partial_response(
    mut reader: BlobReader<std::fs::File>,
    size: u64,
    start: u64,
    end: u64,
) -> Result<Response, ApiError> {
    // Media elements ask for "bytes=0-"; answering in slices keeps memory bounded.
    let end = end.min(start + MAX_RANGE_BYTES - 1);
    let bytes = blocking(move || Ok(reader.read_range(start, end)?)).await?;
    Ok((
        StatusCode::PARTIAL_CONTENT,
        [(header::CONTENT_RANGE, format!("bytes {start}-{end}/{size}"))],
        bytes,
    )
        .into_response())
}

fn full_response(reader: BlobReader<std::fs::File>, size: u64) -> Response {
    let chunk_count = reader.chunk_count();
    let chunks =
        futures_util::stream::unfold((Some(reader), 0_u64), move |(reader, index)| async move {
            let reader = reader.filter(|_| index < chunk_count)?;
            let read = tokio::task::spawn_blocking(move || {
                let mut reader = reader;
                let chunk = reader.read_chunk(index);
                (reader, chunk)
            })
            .await;
            Some(match read {
                Ok((reader, Ok(chunk))) => (Ok(Bytes::from(chunk)), (Some(reader), index + 1)),
                Ok((_, Err(error))) => (Err(std::io::Error::other(error)), (None, index)),
                Err(error) => (Err(std::io::Error::other(error)), (None, index)),
            })
        });
    (
        [(header::CONTENT_LENGTH, size.to_string())],
        Body::from_stream(chunks),
    )
        .into_response()
}

async fn read_thumbnail(
    State(state): State<AppState>,
    Path(id): Path<NodeId>,
) -> Result<Response, ApiError> {
    let vault = state.vault()?;
    Ok(match blocking(move || vault.thumbnail(&id)).await? {
        Some(jpeg) => ([(header::CONTENT_TYPE, "image/jpeg")], jpeg).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    })
}

async fn store_thumbnail(
    State(state): State<AppState>,
    Path(id): Path<NodeId>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let vault = state.vault()?;
    blocking(move || vault.store_thumbnail(&id, &body)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! content_type_tests {
        ($($name:ident: $mime:expr => $expected:expr,)*) => {$(
            #[test]
            fn $name() {
                assert_eq!(safe_content_type($mime), $expected);
            }
        )*};
    }

    content_type_tests! {
        safe_content_type_keeps_jpeg: "image/jpeg" => "image/jpeg",
        safe_content_type_keeps_video: "video/mp4" => "video/mp4",
        safe_content_type_keeps_audio: "audio/mpeg" => "audio/mpeg",
        safe_content_type_keeps_pdf: "application/pdf" => "application/pdf",
        safe_content_type_turns_html_into_plain_text: "text/html" => "text/plain; charset=utf-8",
        safe_content_type_blocks_svg: "image/svg+xml" => "application/octet-stream",
        safe_content_type_blocks_javascript: "application/javascript" => "application/octet-stream",
    }

    #[test]
    fn content_disposition_percent_encodes_unicode_and_spaces() {
        assert_eq!(
            content_disposition("Été 2026.jpg"),
            "attachment; filename*=UTF-8''%C3%89t%C3%A9%202026.jpg"
        );
    }

    #[test]
    fn session_cookie_is_found_among_other_cookies() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("theme=dark; fortress_session=abc123"),
        );
        assert_eq!(session_cookie(&headers), Some("abc123"));
    }

    #[test]
    fn session_cookie_with_a_longer_name_is_ignored() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("fortress_session_old=abc123"),
        );
        assert_eq!(session_cookie(&headers), None);
    }

    /// Every relative import of every module must be a module the server serves.
    #[test]
    fn script_imports_all_resolve_to_served_scripts() {
        let missing: Vec<String> = SCRIPTS
            .iter()
            .flat_map(|(_, body)| body.split("from \"./").skip(1))
            .filter_map(|rest| rest.split('"').next())
            .filter(|name| find_script(name).is_none())
            .map(str::to_owned)
            .collect();
        assert_eq!(missing, Vec::<String>::new());
    }

    #[test]
    fn find_script_with_an_unknown_name_is_none() {
        assert_eq!(find_script("../vault.json"), None);
    }

    #[test]
    fn themed_index_sets_the_theme_on_the_html_tag() {
        let preferences = Preferences {
            theme: crate::config::Theme::Rose,
            ..Preferences::default()
        };
        assert!(themed_index(preferences).contains("<html lang=\"en\" data-theme=\"rose\" "));
    }

    #[test]
    fn themed_index_sets_the_version_on_the_html_tag() {
        let expected = format!("data-version=\"{}", env!("CARGO_PKG_VERSION"));
        assert!(themed_index(Preferences::default()).contains(&expected));
    }

    #[test]
    fn constant_time_eq_with_different_lengths_is_false() {
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod http_tests;
