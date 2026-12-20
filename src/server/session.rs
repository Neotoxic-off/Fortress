//! Choosing, creating, opening, unlocking and locking the vault, and its password and recovery key.

use std::path::PathBuf;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use std::sync::Arc;

use super::{ApiError, AppState, SESSION_COOKIE, blocking, constant_time_eq};
use crate::config::vault_root;
use crate::grants::GrantKind;
use crate::importer::ImportProgress;
use crate::share;
use crate::vault::{MIN_PASSWORD_CHARS, Vault, VaultError};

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
pub(super) struct Status {
    vault_path: Option<String>,
    default_location: String,
    initialized: bool,
    unlocked: bool,
    min_password_length: usize,
    #[serde(flatten)]
    open: OpenStatus,
    one_drive_folders: Vec<String>,
}

/// What is only known while unlocked; the defaults while locked.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct OpenStatus {
    has_recovery_key: bool,
    stale_backup: Option<String>,
    /// A re-key started and did not finish.
    rekey_pending: bool,
    /// When Back Up Vault last finished, in seconds since 1970.
    last_backup: Option<u64>,
    holds_files: bool,
}

/// Read only once unlocked: the lock screen must show even with a damaged header.
fn open_status(state: &AppState, vault: &Vault) -> Result<OpenStatus, ApiError> {
    Ok(OpenStatus {
        has_recovery_key: vault.has_recovery_key()?,
        stale_backup: stale_backup_of(vault)?,
        rekey_pending: vault.rekey_pending()?,
        last_backup: state.last_backup(vault.root())?,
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
    let vault = state.vault().ok();
    let unlocked = match &vault {
        Some(vault) => vault.is_unlocked()?,
        None => false,
    };
    let open = match &vault {
        Some(vault) if unlocked => open_status(&state, vault)?,
        _ => OpenStatus::default(),
    };
    Ok(Json(Status {
        vault_path: vault
            .as_ref()
            .map(|vault| vault.root().display().to_string()),
        default_location: state.0.default_location.display().to_string(),
        initialized: vault.as_ref().is_some_and(|vault| vault.is_initialized()),
        unlocked,
        min_password_length: MIN_PASSWORD_CHARS,
        open,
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
    Package,
}

#[derive(Deserialize)]
pub(super) struct PickRequest {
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
        PickMode::Package => dialog
            .set_title("Open Share Package")
            .add_filter("Fortress share package", &[share::EXTENSION])
            .pick_file()
            .map(|file| vec![file]),
    }
    .unwrap_or_default()
}

/// Shows a native dialog; whatever the user picks may then be imported, used as a location,
/// exported to or backed up to.
pub(super) async fn pick(
    State(state): State<AppState>,
    Json(request): Json<PickRequest>,
) -> Result<Json<Vec<String>>, ApiError> {
    let mode = request.mode;
    let kind = match mode {
        PickMode::Location => GrantKind::Location,
        PickMode::Export => GrantKind::Export,
        PickMode::Backup => GrantKind::Backup,
        PickMode::Package => GrantKind::Package,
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
pub(super) struct SetupRequest {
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
pub(super) async fn setup(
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
pub(super) struct OpenRequest {
    path: String,
}

pub(super) async fn open_existing(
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
pub(super) struct PasswordRequest {
    password: String,
}

pub(super) async fn unlock(
    State(state): State<AppState>,
    Json(request): Json<PasswordRequest>,
) -> Result<StatusCode, ApiError> {
    let password = Zeroizing::new(request.password);
    let vault = state.vault()?;
    blocking(move || vault.unlock(&password)).await?;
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
    let current = Zeroizing::new(request.current);
    let password = Zeroizing::new(request.password);
    let vault = state.vault()?;
    let stale_copy = blocking(move || vault.change_password(&current, &password)).await?;
    Ok(Json(PasswordReply {
        stale_backup: stale_copy.as_deref().map(as_text),
    }))
}

pub(super) async fn replace_recovery_key(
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
pub(super) struct RecoverRequest {
    recovery_key: String,
    password: String,
}

/// Sets a new password with the recovery key; the window then unlocks with that password.
pub(super) async fn recover(
    State(state): State<AppState>,
    Json(request): Json<RecoverRequest>,
) -> Result<StatusCode, ApiError> {
    let recovery_key = Zeroizing::new(request.recovery_key);
    let password = Zeroizing::new(request.password);
    let vault = state.vault()?;
    blocking(move || vault.recover_password(&recovery_key, &password)).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn lock(State(state): State<AppState>) -> Result<StatusCode, ApiError> {
    state.ensure_idle()?;
    state.vault()?.lock()?;
    state.imported_sources()?.clear();
    Ok(StatusCode::NO_CONTENT)
}

/// Gives the vault a new key: every file is encrypted again on a worker thread. Answers with the
/// recovery key that works once that ends; the current one works until then.
pub(super) async fn start_rekey(
    State(state): State<AppState>,
    Json(request): Json<PasswordRequest>,
) -> Result<Response, ApiError> {
    let password = Zeroizing::new(request.password);
    let vault = state.vault()?;
    state.ensure_idle()?;
    let started = Arc::clone(&vault);
    let recovery_key = blocking(move || started.begin_rekey(&password)).await?;
    state.0.rekey.start(move |task| vault.rekey(task))?;
    recovery_key_response(&RecoveryKeyReply {
        recovery_key: &recovery_key,
    })
}

pub(super) async fn rekey_progress(
    State(state): State<AppState>,
) -> Result<Json<ImportProgress>, ApiError> {
    Ok(Json(state.0.rekey.progress()?))
}
