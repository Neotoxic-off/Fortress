//! Sealing a selection into a share package, and opening one into the vault.

use std::path::PathBuf;
use std::slice;
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde::{Deserialize, Serialize, Serializer};
use zeroize::Zeroizing;

use super::{ApiError, AppState, blocking};
use crate::grants::GrantKind;
use fortress_core::exporter::check_destination;
use fortress_core::importer::ImportProgress;
use fortress_core::index::{NodeId, validate_name};
use fortress_core::share::{self, Package, SealJob};
use fortress_core::vault::{Vault, VaultError};

fn unlocked_vault(state: &AppState) -> Result<Arc<Vault>, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    if !vault.is_unlocked()? {
        return Err(ApiError(VaultError::Locked));
    }
    Ok(vault)
}

#[derive(Deserialize)]
pub(super) struct SealRequest {
    ids: Vec<NodeId>,
    destination: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SealStarted {
    /// Shown once by the page; the server keeps no copy.
    #[serde(serialize_with = "plain_text")]
    passphrase: Zeroizing<String>,
    progress: ImportProgress,
}

fn plain_text<S: Serializer>(text: &Zeroizing<String>, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(text)
}

/// Seals the items into a new package in a folder the user picked in a native dialog.
pub(super) async fn start_seal(
    State(state): State<AppState>,
    Json(request): Json<SealRequest>,
) -> Result<Json<SealStarted>, ApiError> {
    let vault: Arc<Vault> = unlocked_vault(&state)?;
    let folder: PathBuf = PathBuf::from(request.destination);
    if !state.0.grants.contains(GrantKind::Export, &folder)? {
        return Err(ApiError(VaultError::Rejected(
            "Choose the folder with the folder picker.".to_owned(),
        )));
    }
    check_destination(&folder, vault.root())?;
    let job: SealJob = SealJob {
        items: vault.export_plan(&request.ids)?,
        vault,
        kdf: state.0.kdf,
        folder: folder.clone(),
        passphrase: share::new_passphrase()?,
    };
    let passphrase: Zeroizing<String> = job.passphrase.clone();
    state.start_job(|| state.0.sharing.start(move |task| job.run(task)))?;
    state
        .0
        .grants
        .take_all(GrantKind::Export, slice::from_ref(&folder))?;
    Ok(Json(SealStarted {
        passphrase,
        progress: state.0.sharing.progress()?,
    }))
}

#[derive(Deserialize)]
pub(super) struct OpenRequest {
    path: String,
    passphrase: String,
    /// The new folder the content goes into, named by the page in the user's own date.
    folder: String,
}

/// Opens a package picked in a native dialog; a wrong passphrase is refused here, before the
/// content is decrypted into the vault in the background. The package is only read.
pub(super) async fn start_open(
    State(state): State<AppState>,
    Json(request): Json<OpenRequest>,
) -> Result<Json<ImportProgress>, ApiError> {
    let vault: Arc<Vault> = unlocked_vault(&state)?;
    let path: PathBuf = PathBuf::from(request.path);
    if !state.0.grants.contains(GrantKind::Package, &path)? {
        return Err(ApiError(VaultError::Rejected(
            "Choose the package with the file picker.".to_owned(),
        )));
    }
    validate_name(&request.folder).map_err(VaultError::from)?;
    let passphrase: Zeroizing<String> = Zeroizing::new(request.passphrase);
    let opened: PathBuf = path.clone();
    let package: Package = blocking(move || share::open(&opened, &passphrase)).await?;
    let folder: String = request.folder;
    state.start_job(|| {
        state
            .0
            .sharing
            .start(move |task| package.add_to(&vault, &folder, task))
    })?;
    state
        .0
        .grants
        .take_all(GrantKind::Package, slice::from_ref(&path))?;
    Ok(Json(state.0.sharing.progress()?))
}

pub(super) async fn share_progress(
    State(state): State<AppState>,
) -> Result<Json<ImportProgress>, ApiError> {
    Ok(Json(state.0.sharing.progress()?))
}
