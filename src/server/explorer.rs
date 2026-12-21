//! The Explorer menu setting, and the question about items sent from that menu.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};

use super::transfer::{ImportRequest, start_import};
use super::{ApiError, AppState, blocking};
use crate::explorer::ExplorerMenu;
use crate::grants::GrantKind;
use crate::handoff::Batch;
use crate::importer::{ImportFailure, ImportProgress};
use crate::index::NodeId;
use crate::vault::{Vault, VaultError};

const UNSORTED_FOLDER: &str = "Unsorted";
const TOUCHES_THE_VAULT: &str = "It is the Fortress vault, holds it or is inside it.";
const NOT_WAITING: &str = "Those items are no longer waiting. Add them again from Explorer.";

#[derive(Serialize, Deserialize)]
pub(super) struct MenuSetting {
    enabled: bool,
}

pub(super) async fn read_menu(
    State(state): State<AppState>,
) -> Result<Json<MenuSetting>, ApiError> {
    let enabled = ExplorerMenu::is_shown(&state.0.config)?;
    Ok(Json(MenuSetting { enabled }))
}

pub(super) async fn store_menu(
    State(state): State<AppState>,
    Json(wanted): Json<MenuSetting>,
) -> Result<Json<MenuSetting>, ApiError> {
    blocking(move || {
        let (menu, config) = (&state.0.explorer_menu, &state.0.config);
        if wanted.enabled {
            menu.show(config)?;
        } else {
            menu.hide(config)?;
        }
        Ok(Json(wanted))
    })
    .await
}

/// What the page asks about; its answer names only the id, never a path.
#[derive(Serialize)]
pub(super) struct Offer {
    id: String,
    paths: Vec<String>,
    /// Left out of the import, each with the reason.
    refused: Vec<ImportFailure>,
}

fn unlocked_vault(state: &AppState) -> Result<Arc<Vault>, ApiError> {
    let vault = state.vault()?;
    if vault.is_unlocked()? {
        Ok(vault)
    } else {
        Err(ApiError(VaultError::Locked))
    }
}

/// Why an item cannot be offered; `None` when it can. Links are resolved on both sides.
fn refusal(item: &str, vault_root: &Path) -> Option<String> {
    match Path::new(item).canonicalize() {
        Ok(real) if real.starts_with(vault_root) || vault_root.starts_with(&real) => {
            Some(TOUCHES_THE_VAULT.to_owned())
        }
        Ok(_) => None,
        Err(error) => Some(format!("It could not be read: {error}")),
    }
}

fn check_batch(batch: Batch, vault_root: &Path) -> Offer {
    let mut offer = Offer {
        id: batch.id,
        paths: Vec::new(),
        refused: Vec::new(),
    };
    for path in batch.items {
        match refusal(&path, vault_root) {
            None => offer.paths.push(path),
            Some(reason) => offer.refused.push(ImportFailure { path, reason }),
        }
    }
    offer
}

/// The next batch to ask about, or null. Refused while locked, so no path reaches the lock screen.
pub(super) async fn next_handoff(
    State(state): State<AppState>,
) -> Result<Json<Option<Offer>>, ApiError> {
    let vault = unlocked_vault(&state)?;
    let Some(batch) = state.0.handoffs.next()? else {
        return Ok(Json(None));
    };
    let offer = blocking(move || {
        let root = vault.root().canonicalize().map_err(anyhow::Error::from)?;
        Ok(check_batch(batch, &root))
    })
    .await?;
    // Only what the page is about to show can be confirmed.
    if state.0.handoffs.take(&offer.id)?.is_some() && !offer.paths.is_empty() {
        state.0.handoffs.put_back(Batch {
            id: offer.id.clone(),
            items: offer.paths.clone(),
        })?;
    }
    Ok(Json(Some(offer)))
}

#[derive(Deserialize)]
pub(super) struct HandoffAnswer {
    id: String,
}

/// The user agreed: imports the batch into Unsorted. A batch that cannot start keeps waiting.
pub(super) async fn confirm_handoff(
    State(state): State<AppState>,
    Json(answer): Json<HandoffAnswer>,
) -> Result<Json<ImportProgress>, ApiError> {
    let vault = unlocked_vault(&state)?;
    // Before Unsorted is made; `start_import` checks again.
    state.ensure_not_rekeying()?;
    let batch = state
        .0
        .handoffs
        .take(&answer.id)?
        .ok_or_else(|| ApiError(VaultError::Rejected(NOT_WAITING.to_owned())))?;
    let started = match blocking(move || unsorted_folder(&vault)).await {
        Ok(parent) => import_items(&state, parent, &batch.items).await,
        Err(error) => Err(error),
    };
    if started.is_err() {
        state.0.handoffs.put_back(batch)?;
    }
    started
}

/// The top folder Unsorted, made when it is missing.
fn unsorted_folder(vault: &Vault) -> Result<Option<NodeId>, VaultError> {
    vault
        .ensure_folder_paths(None, &[vec![UNSORTED_FOLDER.to_owned()]])?
        .pop()
        .unwrap_or(Ok(None))
        .map_err(VaultError::Index)
}

/// Starts the import as a drop on the window does; the grant does not outlive a refused start.
async fn import_items(
    state: &AppState,
    parent: Option<NodeId>,
    items: &[String],
) -> Result<Json<ImportProgress>, ApiError> {
    let granted: Vec<PathBuf> = items.iter().map(PathBuf::from).collect();
    let grants = &state.0.grants;
    grants.allow(GrantKind::Import, granted.iter().cloned())?;
    let request = ImportRequest {
        parent,
        paths: items.to_vec(),
    };
    let started = start_import(State(state.clone()), Json(request)).await;
    if started.is_err() {
        grants.take_all(GrantKind::Import, &granted)?;
    }
    started
}

/// The user declined: the batch is forgotten and the files stay as they are.
pub(super) async fn decline_handoff(
    State(state): State<AppState>,
    Json(answer): Json<HandoffAnswer>,
) -> Result<StatusCode, ApiError> {
    state.0.handoffs.take(&answer.id)?;
    Ok(StatusCode::NO_CONTENT)
}
