//! Jobs that run on a worker thread and report progress: import, export, check, backup and repair.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde::Deserialize;

use super::folders::Scoped;
use super::{ApiError, AppState, blocking};
use crate::grants::GrantKind;
use fortress_core::exporter::{ExportTarget, Exporter, check_destination};
use fortress_core::importer::{ImportProgress, Importer};
use fortress_core::index::NodeId;
use fortress_core::task::Task;
use fortress_core::vault::{BackupTarget, Vault, VaultError};

const PICK_BACKUP: &str = "Choose the backup folder with the folder picker.";

#[derive(Deserialize)]
pub(super) struct ImportRequest {
    pub(super) parent: Option<NodeId>,
    /// The file the one path is a new version of; `parent` is then not used.
    #[serde(default)]
    pub(super) replaces: Option<NodeId>,
    pub(super) paths: Vec<String>,
}

/// The one path of a request about one file.
fn only_one(paths: Vec<PathBuf>) -> Result<PathBuf, VaultError> {
    let [path]: [PathBuf; 1] = paths
        .try_into()
        .map_err(|_| VaultError::Rejected("Choose one file as the new version.".to_owned()))?;
    Ok(path)
}

pub(super) async fn start_import(
    Scoped(state): Scoped,
    Json(request): Json<ImportRequest>,
) -> Result<Json<ImportProgress>, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    if !vault.is_unlocked()? {
        return Err(ApiError(VaultError::Locked));
    }
    state.ensure_not_rekeying()?;
    let paths: Vec<PathBuf> = request.paths.into_iter().map(PathBuf::from).collect();
    if !state.0.grants.take_all(GrantKind::Import, &paths)? {
        return Err(ApiError(VaultError::Rejected(
            "Fortress only imports items you dropped on its window or picked.".to_owned(),
        )));
    }
    // An import into a shared folder leaves the originals where they are.
    if !state.is_about_a_folder() {
        state.imported_sources()?.extend(paths.iter().cloned());
    }
    let importer: &Importer = &state.0.importer;
    state.start_job(|| match request.replaces {
        Some(old) => importer.enqueue_version(&vault, old, only_one(paths)?),
        None => importer.enqueue(&vault, request.parent.as_ref(), paths),
    })?;
    Ok(Json(state.0.importer.progress()?))
}

pub(super) async fn import_progress(
    State(state): State<AppState>,
) -> Result<Json<ImportProgress>, ApiError> {
    Ok(Json(state.0.importer.progress()?))
}

pub(super) async fn cancel_import(
    State(state): State<AppState>,
) -> Result<Json<ImportProgress>, ApiError> {
    Ok(Json(state.0.importer.cancel()?))
}

#[derive(Deserialize)]
pub(super) struct DuplicatesAnswer {
    /// True imports the files the vault already holds anyway; false skips them.
    import: bool,
}

pub(super) async fn answer_duplicates(
    State(state): State<AppState>,
    Json(answer): Json<DuplicatesAnswer>,
) -> Result<Json<ImportProgress>, ApiError> {
    Ok(Json(state.0.importer.answer_duplicates(answer.import)?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ExportRequest {
    ids: Vec<NodeId>,
    destination: String,
    /// Removes location and camera details from JPEG, PNG and WebP photos.
    clean_photos: bool,
}

/// Writes unencrypted copies, so only into a folder the user picked for that in a native dialog.
pub(super) async fn start_export(
    Scoped(state): Scoped,
    Json(request): Json<ExportRequest>,
) -> Result<Json<ImportProgress>, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    if !vault.is_unlocked()? {
        return Err(ApiError(VaultError::Locked));
    }
    state.ensure_not_rekeying()?;
    let destination: PathBuf = PathBuf::from(request.destination);
    if !state
        .0
        .grants
        .take_all(GrantKind::Export, std::slice::from_ref(&destination))?
    {
        return Err(ApiError(VaultError::Rejected(
            "Choose the export folder with the folder picker.".to_owned(),
        )));
    }
    // A shared folder is inside the vault, whose folder takes no readable copies either.
    check_destination(&destination, state.home().vault()?.root())?;
    let exporter: Exporter = state.0.exporter.clone();
    let target: ExportTarget = ExportTarget {
        folder: destination,
        clean_photos: request.clean_photos,
    };
    let starter: AppState = state.clone();
    blocking(move || starter.start_job(|| exporter.enqueue(&vault, &request.ids, target))).await?;
    Ok(Json(state.0.exporter.progress()?))
}

pub(super) async fn export_progress(
    State(state): State<AppState>,
) -> Result<Json<ImportProgress>, ApiError> {
    Ok(Json(state.0.exporter.progress()?))
}

pub(super) async fn cancel_export(
    State(state): State<AppState>,
) -> Result<Json<ImportProgress>, ApiError> {
    Ok(Json(state.0.exporter.cancel()?))
}

/// The vault, for a job that may not run during a re-key.
fn unlocked_vault(state: &AppState) -> Result<Arc<Vault>, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    if !vault.is_unlocked()? {
        return Err(ApiError(VaultError::Locked));
    }
    state.ensure_not_rekeying()?;
    Ok(vault)
}

/// Decrypts every file on a worker thread and reports what is damaged; it changes nothing.
pub(super) async fn start_check(
    State(state): State<AppState>,
) -> Result<Json<ImportProgress>, ApiError> {
    let vault: Arc<Vault> = unlocked_vault(&state)?;
    state.start_job(|| state.0.checker.start(move |task| vault.check(task)))?;
    Ok(Json(state.0.checker.progress()?))
}

pub(super) async fn check_progress(
    State(state): State<AppState>,
) -> Result<Json<ImportProgress>, ApiError> {
    Ok(Json(state.0.checker.progress()?))
}

#[derive(Deserialize)]
pub(super) struct BackupRequest {
    /// Null: the folder of the last backup.
    destination: Option<String>,
}

fn take_backup_grant(state: &AppState, kind: GrantKind, folder: &PathBuf) -> Result<(), ApiError> {
    if state
        .0
        .grants
        .take_all(kind, std::slice::from_ref(folder))?
    {
        Ok(())
    } else {
        Err(ApiError(VaultError::Rejected(PICK_BACKUP.to_owned())))
    }
}

/// The folder the user picked for the backup, or else the one the last backup went into.
async fn backup_target(
    state: &AppState,
    vault: Arc<Vault>,
    destination: Option<String>,
) -> Result<BackupTarget, ApiError> {
    if let Some(destination) = destination.map(PathBuf::from) {
        take_backup_grant(state, GrantKind::Backup, &destination)?;
        return blocking(move || vault.backup_target(&destination)).await;
    }
    let known: Option<PathBuf> = state.0.config.backup_folder(vault.root())?;
    let folder: PathBuf =
        known.ok_or_else(|| ApiError(VaultError::Rejected(PICK_BACKUP.to_owned())))?;
    blocking(move || vault.known_backup_target(&folder)).await
}

/// Mirrors the vault into a folder the user picked for that in a native dialog, now or for the
/// last backup: the mirror removes files there, so no other path is accepted.
pub(super) async fn start_backup(
    State(state): State<AppState>,
    Json(request): Json<BackupRequest>,
) -> Result<Json<ImportProgress>, ApiError> {
    let vault: Arc<Vault> = unlocked_vault(&state)?;
    let target: BackupTarget =
        backup_target(&state, Arc::clone(&vault), request.destination).await?;
    let config: AppState = state.clone();
    state.start_job(|| {
        state.0.backup.start(move |task| {
            vault.back_up(&target, task)?;
            config.record_backup(vault.root(), target.root());
            config.back_up_folders(&target, task)
        })
    })?;
    Ok(Json(state.0.backup.progress()?))
}

pub(super) async fn backup_progress(
    State(state): State<AppState>,
) -> Result<Json<ImportProgress>, ApiError> {
    Ok(Json(state.0.backup.progress()?))
}

#[derive(Deserialize)]
pub(super) struct RepairRequest {
    source: String,
}

/// Puts back damaged or missing files from the backup in a folder the user picked for that.
pub(super) async fn start_repair(
    State(state): State<AppState>,
    Json(request): Json<RepairRequest>,
) -> Result<Json<ImportProgress>, ApiError> {
    let vault: Arc<Vault> = unlocked_vault(&state)?;
    let folder: PathBuf = PathBuf::from(request.source);
    take_backup_grant(&state, GrantKind::Repair, &folder)?;
    let checked: Arc<Vault> = Arc::clone(&vault);
    let source: BackupTarget = blocking(move || checked.repair_source(&folder)).await?;
    let repair: &Task = &state.0.repair;
    state.start_job(|| repair.start(move |task| vault.repair_from(&source, task)))?;
    Ok(Json(repair.progress()?))
}

pub(super) async fn repair_progress(
    State(state): State<AppState>,
) -> Result<Json<ImportProgress>, ApiError> {
    Ok(Json(state.0.repair.progress()?))
}
