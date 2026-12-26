//! Choosing, creating, opening, unlocking and locking the vault, and its password and recovery key.

use std::path::PathBuf;
use std::time::Instant;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use std::sync::Arc;

use super::{ApiError, AppState, SESSION_COOKIE, blocking, constant_time_eq};
use crate::grants::GrantKind;
use fortress_core::config::{Protection, vault_root};
use fortress_core::importer::{ImportProgress, Importer};
use fortress_core::journal;
use fortress_core::share;
use fortress_core::vault::{MIN_PASSWORD_CHARS, OlderCopy, Vault, VaultError};

#[derive(Deserialize)]
pub(super) struct LaunchQuery {
    token: String,
}

pub(super) async fn launch(
    State(state): State<AppState>,
    Query(query): Query<LaunchQuery>,
) -> Response {
    if !constant_time_eq(query.token.as_bytes(), state.0.token.as_bytes()) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let cookie: String = format!(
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
pub(super) struct Status {
    vault_path: Option<String>,
    default_location: String,
    initialized: bool,
    unlocked: bool,
    /// Show Only These is on: the window sees the chosen files and nothing else.
    showing: bool,
    min_password_length: usize,
    #[serde(flatten)]
    format: FormatStatus,
    #[serde(flatten)]
    open: OpenStatus,
    one_drive_folders: Vec<String>,
}

/// What is only known while unlocked; the defaults while locked and during Show Only These.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct OpenStatus {
    #[serde(flatten)]
    recovery: RecoveryStatus,
    stale_backup: Option<String>,
    /// A re-key started and did not finish.
    rekey_pending: bool,
    /// When Back Up Vault last finished, in seconds since 1970.
    last_backup: Option<u64>,
    /// Where that backup went; its drive may be unplugged.
    backup_folder: Option<String>,
    holds_files: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FormatStatus {
    /// Only known while unlocked: the vault is of format 2, kept in device logs.
    log_format: bool,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct RecoveryStatus {
    has_recovery_key: bool,
    /// The newest recovery key was never confirmed as written down: the page offers a new one.
    recovery_key_unconfirmed: bool,
}

/// Read only once unlocked: the lock screen must show even with a damaged header.
fn open_status(state: &AppState, vault: &Vault) -> Result<OpenStatus, ApiError> {
    Ok(OpenStatus {
        recovery: RecoveryStatus {
            has_recovery_key: vault.has_recovery_key()?,
            recovery_key_unconfirmed: vault.recovery_key_unconfirmed()?,
        },
        stale_backup: stale_backup_of(vault)?,
        rekey_pending: vault.rekey_pending()?,
        last_backup: state.last_backup(vault.root())?,
        backup_folder: state
            .0
            .config
            .backup_folder(vault.root())?
            .as_deref()
            .map(as_text),
        holds_files: vault.holds_files()?,
    })
}

/// `vault.json.bak` while it still opens with secrets the vault no longer uses.
fn stale_backup_of(vault: &Vault) -> Result<Option<String>, VaultError> {
    Ok(vault.stale_header_copy()?.as_deref().map(as_text))
}

fn as_text(path: &std::path::Path) -> String {
    path.display().to_string()
}

pub(super) async fn status(State(state): State<AppState>) -> Result<Json<Status>, ApiError> {
    let vault: Option<Arc<Vault>> = state.vault().ok();
    let unlocked: bool = match &vault {
        Some(vault) => vault.is_unlocked()?,
        None => false,
    };
    let showing: bool = !state.shown()?.is_empty();
    let (open, log_format): (OpenStatus, bool) = match &vault {
        Some(vault) if unlocked && !showing => (open_status(&state, vault)?, vault.is_upgraded()?),
        _ => (OpenStatus::default(), false),
    };
    Ok(Json(Status {
        vault_path: vault
            .as_ref()
            .map(|vault| vault.root().display().to_string()),
        default_location: state.0.default_location.display().to_string(),
        initialized: vault.as_ref().is_some_and(|vault| vault.is_initialized()),
        unlocked,
        showing,
        min_password_length: MIN_PASSWORD_CHARS,
        format: FormatStatus { log_format },
        open,
        one_drive_folders: state.0.one_drive_folders.clone(),
    }))
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum PickMode {
    Files,
    Version,
    Folders,
    Location,
    Export,
    Backup,
    Repair,
    Package,
    Logins,
}

#[derive(Deserialize)]
pub(super) struct PickRequest {
    mode: PickMode,
}

fn show_picker(mode: PickMode) -> Vec<PathBuf> {
    let dialog: rfd::FileDialog = rfd::FileDialog::new();
    match mode {
        PickMode::Files => dialog.set_title("Import Files").pick_files(),
        PickMode::Version => dialog
            .set_title("Choose the New Version")
            .pick_file()
            .map(|file| vec![file]),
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
        PickMode::Repair => dialog
            .set_title("Repair From")
            .pick_folder()
            .map(|folder| vec![folder]),
        PickMode::Package => dialog
            .set_title("Open Share Package")
            .add_filter("Fortress share package", &[share::EXTENSION])
            .pick_file()
            .map(|file| vec![file]),
        PickMode::Logins => dialog
            .set_title("Import Passwords")
            .add_filter("Exported passwords", &["csv", "json"])
            .pick_file()
            .map(|file| vec![file]),
    }
    .unwrap_or_default()
}

/// Shows a native dialog; whatever the user picks may then be imported, used as a location,
/// exported to, backed up to or repaired from.
pub(super) async fn pick(
    State(state): State<AppState>,
    Json(request): Json<PickRequest>,
) -> Result<Json<Vec<String>>, ApiError> {
    let mode: PickMode = request.mode;
    let kind: GrantKind = match mode {
        PickMode::Location => GrantKind::Location,
        PickMode::Export => GrantKind::Export,
        PickMode::Backup => GrantKind::Backup,
        PickMode::Repair => GrantKind::Repair,
        PickMode::Package => GrantKind::Package,
        PickMode::Logins => GrantKind::Logins,
        PickMode::Files | PickMode::Version | PickMode::Folders => GrantKind::Import,
    };
    let picked: Vec<PathBuf> = blocking(move || Ok(show_picker(mode))).await?;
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

pub(super) fn require_granted(state: &AppState, path: &std::path::Path) -> Result<(), ApiError> {
    if *path == state.0.default_location || state.0.grants.contains(GrantKind::Location, path)? {
        Ok(())
    } else {
        Err(ApiError(VaultError::Rejected(
            "Choose the folder with the folder picker.".to_owned(),
        )))
    }
}

#[derive(Deserialize)]
pub(super) struct SetupRequest {
    location: String,
    password: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RecoveryKeyReply<'a> {
    recovery_key: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RekeyKeyReply<'a> {
    recovery_key: Option<&'a str>,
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
    let body: Vec<u8> = serde_json::to_vec(reply).map_err(|error| ApiError(error.into()))?;
    Ok(([(header::CONTENT_TYPE, "application/json")], body).into_response())
}

/// Answers with the new vault's recovery key, which is shown once.
pub(super) async fn setup(
    State(state): State<AppState>,
    Json(request): Json<SetupRequest>,
) -> Result<Response, ApiError> {
    let password: Zeroizing<String> = Zeroizing::new(request.password);
    let location: PathBuf = PathBuf::from(request.location);
    require_granted(&state, &location)?;
    let recovery_key: Zeroizing<String> = blocking(move || {
        state.while_idle(|| {
            let vault: Arc<Vault> = Arc::new(state.vault_at(vault_root(&location)));
            let protection: Protection = state.protection_of_a_new_vault()?;
            let recovery_key: Zeroizing<String> = vault.create(&password)?;
            state.switch_vault(Arc::clone(&vault))?;
            vault.save_protection(protection)?;
            state.adopt_protection(&vault)?;
            // Ready for other devices from the start. The vault works without: the user can
            // upgrade it later, and must see the recovery key now.
            if let Err(error) = vault.upgrade() {
                journal::error(&format!("the new vault stays of format 1: {error}"));
            }
            Ok(recovery_key)
        })
    })
    .await?;
    recovery_key_response(&RecoveryKeyReply {
        recovery_key: &recovery_key,
    })
}

#[derive(Deserialize)]
pub(super) struct OpenRequest {
    path: String,
}

pub(super) async fn open_existing(
    State(state): State<AppState>,
    Json(request): Json<OpenRequest>,
) -> Result<Json<Status>, ApiError> {
    let picked: PathBuf = PathBuf::from(request.path);
    require_granted(&state, &picked)?;
    // The user may pick the vault folder itself or the folder that holds it.
    let path: PathBuf = [picked.clone(), vault_root(&picked)]
        .into_iter()
        .find(|candidate| Vault::exists_at(candidate))
        .ok_or_else(|| {
            ApiError(VaultError::Rejected(
                "There is no Fortress vault in that folder.".to_owned(),
            ))
        })?;
    let switching: AppState = state.clone();
    blocking(move || {
        let vault: Arc<Vault> = Arc::new(switching.vault_at(path));
        switching.while_idle(|| switching.switch_vault(vault))
    })
    .await?;
    status(State(state)).await
}

#[derive(Deserialize)]
pub(super) struct PasswordRequest {
    password: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct UnlockRequest {
    password: String,
    /// The user was told the vault is older than this PC last saw, and opens it anyway.
    #[serde(default)]
    open_older: bool,
}

pub(super) async fn unlock(
    State(state): State<AppState>,
    Json(request): Json<UnlockRequest>,
) -> Result<StatusCode, ApiError> {
    let password: Zeroizing<String> = Zeroizing::new(request.password);
    let older: OlderCopy = if request.open_older {
        OlderCopy::Open
    } else {
        OlderCopy::Refuse
    };
    let vault: Arc<Vault> = state.vault()?;
    let unlocking: AppState = state.clone();
    blocking(move || {
        vault.unlock_with(&password, older)?;
        unlocking.adopt_protection(&vault)
    })
    .await?;
    state.start_sync_soon();
    state.open_folders_soon();
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct ChangePasswordRequest {
    current: String,
    password: String,
}

/// `stale_backup` names a `vault.json.bak` that still opens with the previous password.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PasswordReply {
    stale_backup: Option<String>,
}

pub(super) async fn change_password(
    State(state): State<AppState>,
    Json(request): Json<ChangePasswordRequest>,
) -> Result<Json<PasswordReply>, ApiError> {
    let current: Zeroizing<String> = Zeroizing::new(request.current);
    let password: Zeroizing<String> = Zeroizing::new(request.password);
    let vault: Arc<Vault> = state.vault()?;
    let stale_copy: Option<PathBuf> =
        blocking(move || vault.change_password(&current, &password)).await?;
    Ok(Json(PasswordReply {
        stale_backup: stale_copy.as_deref().map(as_text),
    }))
}

pub(super) async fn replace_recovery_key(
    State(state): State<AppState>,
    Json(request): Json<PasswordRequest>,
) -> Result<Response, ApiError> {
    let password: Zeroizing<String> = Zeroizing::new(request.password);
    let vault: Arc<Vault> = state.vault()?;
    // A running re-key ends with its own new recovery key, which would replace this one unseen.
    let starter: AppState = state.clone();
    let (recovery_key, stale_copy): (Zeroizing<String>, Option<PathBuf>) =
        blocking(move || starter.start_job(|| vault.replace_recovery_key(&password))).await?;
    // A key a re-key made and the page never took no longer works.
    state.rekey_recovery_key()?.take();
    recovery_key_response(&ReplacedKeyReply {
        recovery_key: &recovery_key,
        stale_backup: stale_copy.as_deref().map(as_text),
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RecoverRequest {
    recovery_key: String,
    password: String,
}

/// Sets a new password with the recovery key; the window then unlocks with that password.
pub(super) async fn recover(
    State(state): State<AppState>,
    Json(request): Json<RecoverRequest>,
) -> Result<StatusCode, ApiError> {
    let recovery_key: Zeroizing<String> = Zeroizing::new(request.recovery_key);
    let password: Zeroizing<String> = Zeroizing::new(request.password);
    let vault: Arc<Vault> = state.vault()?;
    blocking(move || vault.recover_password(&recovery_key, &password)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TestKeyRequest {
    recovery_key: String,
}

/// Tells whether a recovery key opens this vault, and changes nothing.
pub(super) async fn test_recovery_key(
    State(state): State<AppState>,
    Json(request): Json<TestKeyRequest>,
) -> Result<StatusCode, ApiError> {
    let recovery_key: Zeroizing<String> = Zeroizing::new(request.recovery_key);
    let vault: Arc<Vault> = state.vault()?;
    blocking(move || vault.test_recovery_key(&recovery_key)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// An import waiting for "Skip them?" skips them, so an idle page can lock.
pub(super) async fn lock(State(state): State<AppState>) -> Result<StatusCode, ApiError> {
    let importer: Importer = state.0.importer.clone();
    blocking(move || Ok(importer.skip_question()?)).await?;
    let vault: Arc<Vault> = state.vault()?;
    blocking(move || state.lock_vault(&vault)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The user wrote down the recovery key they were shown.
pub(super) async fn confirm_recovery_key(
    State(state): State<AppState>,
) -> Result<StatusCode, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    blocking(move || vault.confirm_recovery_key()).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Gives the vault a new key: every file is encrypted again on a worker thread. The current
/// password and recovery key keep working until that ends; the new recovery key is only made
/// then, and handed out once by `take_rekey_recovery_key`.
pub(super) async fn start_rekey(
    State(state): State<AppState>,
    Json(request): Json<PasswordRequest>,
) -> Result<Json<ImportProgress>, ApiError> {
    let password: Zeroizing<String> = Zeroizing::new(request.password);
    let vault: Arc<Vault> = state.vault()?;
    // From here no other job may start, so none can write with the key the re-key drops.
    let reserving: AppState = state.clone();
    blocking(move || reserving.while_idle(|| reserving.0.rekey.reserve())).await?;
    // The other devices know the old key and the old logs: they join again afterwards.
    state.stop_sync()?;
    let started: Arc<Vault> = Arc::clone(&vault);
    if let Err(error) = blocking(move || started.begin_rekey(&password)).await {
        state.0.rekey.release()?;
        state.start_sync_soon();
        return Err(error);
    }
    let shared: AppState = state.clone();
    state.0.rekey.spawn(move |task| {
        let recovery_key: Zeroizing<String> = vault.rekey(task)?;
        *shared
            .rekey_recovery_key()
            .map_err(|ApiError(error)| error)? = Some(recovery_key);
        Ok(())
    });
    Ok(Json(state.0.rekey.progress()?))
}

/// The recovery key the last re-key made, once; null when it was taken already, or when no
/// re-key finished since the vault was unlocked.
pub(super) async fn take_rekey_recovery_key(
    State(state): State<AppState>,
) -> Result<Response, ApiError> {
    let recovery_key: Option<Zeroizing<String>> = state.rekey_recovery_key()?.take();
    recovery_key_response(&RekeyKeyReply {
        recovery_key: recovery_key.as_deref().map(String::as_str),
    })
}

pub(super) async fn rekey_progress(
    State(state): State<AppState>,
) -> Result<Json<ImportProgress>, ApiError> {
    Ok(Json(state.0.rekey.progress()?))
}

/// Converts the unlocked vault to format 2, which devices can share. The vault stays
/// unlocked; no job may run meanwhile.
pub(super) async fn upgrade(State(state): State<AppState>) -> Result<StatusCode, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    blocking(move || state.while_idle(|| vault.upgrade())).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The page plays media: that counts as the user being there, though Windows sees no input.
pub(super) async fn media_playing(State(state): State<AppState>) -> Result<StatusCode, ApiError> {
    state.record_media(Instant::now())?;
    Ok(StatusCode::NO_CONTENT)
}
