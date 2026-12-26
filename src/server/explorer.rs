//! The Explorer menu setting, and the question about items sent from that menu.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::anyhow;
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};

use super::folders::Scoped;
use super::transfer::{ImportRequest, start_import};
use super::{ApiError, AppState, blocking};
use crate::explorer::ExplorerMenu;
use crate::grants::{GrantKind, Grants};
use crate::handoff::{Batch, Item, Target};
use fortress_core::config::ConfigStore;
use fortress_core::importer::{ImportFailure, ImportProgress};
use fortress_core::index::NodeId;
use fortress_core::path_text::plain_path;
use fortress_core::vault::{Vault, VaultError};

const UNSORTED_FOLDER: &str = "Unsorted";
const TOUCHES_THE_VAULT: &str = "It is the Fortress vault, holds it or is inside it.";
const CHANGED: &str = "It changed since Fortress asked, so it was left where it is.";
const NOT_WAITING: &str = "Those items are no longer waiting. Add them again from Explorer.";

#[derive(Serialize, Deserialize)]
pub(super) struct MenuSetting {
    enabled: bool,
}

pub(super) async fn read_menu(
    State(state): State<AppState>,
) -> Result<Json<MenuSetting>, ApiError> {
    let enabled: bool = ExplorerMenu::is_shown(&state.0.config)?;
    Ok(Json(MenuSetting { enabled }))
}

pub(super) async fn store_menu(
    State(state): State<AppState>,
    Json(wanted): Json<MenuSetting>,
) -> Result<Json<MenuSetting>, ApiError> {
    blocking(move || {
        let (menu, config): (&ExplorerMenu, &ConfigStore) =
            (&state.0.explorer_menu, &state.0.config);
        if wanted.enabled {
            menu.show(config)?;
        } else {
            menu.hide(config)?;
        }
        Ok(Json(wanted))
    })
    .await
}

/// An item the user may add, where it really is.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OfferedItem {
    path: String,
    /// The path Explorer sent, when a link or a mapped drive in it leads elsewhere.
    sent_as: Option<String>,
    folder: bool,
}

/// What the page asks about; its answer names only the id, never a path.
#[derive(Serialize)]
pub(super) struct Offer {
    id: String,
    items: Vec<OfferedItem>,
    /// Left out of the import, each with the reason.
    refused: Vec<ImportFailure>,
}

fn unlocked_vault(state: &AppState) -> Result<Arc<Vault>, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    if vault.is_unlocked()? {
        Ok(vault)
    } else {
        Err(ApiError(VaultError::Locked))
    }
}

/// The vault folder, links resolved, written like the paths of the items.
fn vault_folder(vault: &Vault) -> Result<PathBuf, VaultError> {
    let root: PathBuf = vault.root().canonicalize().map_err(anyhow::Error::from)?;
    let plain: String =
        plain_path(&root).ok_or_else(|| anyhow!("the vault path is not valid Unicode"))?;
    Ok(PathBuf::from(plain))
}

fn offered(item: &Item, vault_folder: &Path) -> Result<OfferedItem, String> {
    let target: Target = item.target.clone()?;
    let real: &Path = Path::new(&target.path);
    if real.starts_with(vault_folder) || vault_folder.starts_with(real) {
        return Err(TOUCHES_THE_VAULT.to_owned());
    }
    let elsewhere: bool = item.path.to_lowercase() != target.path.to_lowercase();
    Ok(OfferedItem {
        path: target.path,
        sent_as: elsewhere.then(|| item.path.clone()),
        folder: target.folder,
    })
}

fn offer(batch: &Batch, vault_folder: &Path) -> Offer {
    let mut offer: Offer = Offer {
        id: batch.id.clone(),
        items: Vec::new(),
        refused: Vec::new(),
    };
    for item in &batch.items {
        match offered(item, vault_folder) {
            Ok(offered) => offer.items.push(offered),
            Err(reason) => offer.refused.push(ImportFailure {
                path: item.path.clone(),
                reason,
            }),
        }
    }
    offer
}

/// The next batch to ask about, or null; reading it changes nothing. Refused while locked, so no
/// path reaches the lock screen.
pub(super) async fn next_handoff(
    State(state): State<AppState>,
) -> Result<Json<Option<Offer>>, ApiError> {
    let vault: Arc<Vault> = unlocked_vault(&state)?;
    let Some(batch) = state.0.handoffs.next()? else {
        return Ok(Json(None));
    };
    let offer: Offer = blocking(move || Ok(offer(&batch, &vault_folder(&vault)?))).await?;
    Ok(Json(Some(offer)))
}

#[derive(Deserialize)]
pub(super) struct HandoffAnswer {
    id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Confirmed {
    /// The import, or null when no item was left to add.
    progress: Option<ImportProgress>,
    /// Offered, but no longer what the user agreed to.
    left_out: Vec<ImportFailure>,
}

/// The user agreed: imports the batch into Unsorted. A batch that cannot start keeps waiting.
pub(super) async fn confirm_handoff(
    State(state): State<AppState>,
    Json(answer): Json<HandoffAnswer>,
) -> Result<Json<Confirmed>, ApiError> {
    let vault: Arc<Vault> = unlocked_vault(&state)?;
    // Before Unsorted is made; `start_import` checks again.
    state.ensure_not_rekeying()?;
    let batch: Batch = state
        .0
        .handoffs
        .take(&answer.id)?
        .ok_or_else(|| ApiError(VaultError::Rejected(NOT_WAITING.to_owned())))?;
    let confirmed: Result<Confirmed, ApiError> = import_batch(&state, vault, batch.clone()).await;
    if confirmed.is_err() {
        state.0.handoffs.put_back(batch)?;
    }
    Ok(Json(confirmed?))
}

/// Imports the items that are still where and what they were when the user was asked.
async fn import_batch(
    state: &AppState,
    vault: Arc<Vault>,
    batch: Batch,
) -> Result<Confirmed, ApiError> {
    let checked: Arc<Vault> = Arc::clone(&vault);
    let (items, left_out): (Vec<OfferedItem>, Vec<ImportFailure>) =
        blocking(move || Ok(still_offered(&batch, &vault_folder(&checked)?))).await?;
    if items.is_empty() {
        return Ok(Confirmed {
            progress: None,
            left_out,
        });
    }
    let parent: Option<NodeId> = blocking(move || unsorted_folder(&vault)).await?;
    let Json(progress): Json<ImportProgress> = import_items(state, parent, &items).await?;
    Ok(Confirmed {
        progress: Some(progress),
        left_out,
    })
}

fn still_offered(batch: &Batch, vault_folder: &Path) -> (Vec<OfferedItem>, Vec<ImportFailure>) {
    let (mut items, mut left_out): (Vec<OfferedItem>, Vec<ImportFailure>) =
        (Vec::new(), Vec::new());
    for item in &batch.items {
        // One refused in the question was never agreed to.
        let Ok(offered) = offered(item, vault_folder) else {
            continue;
        };
        if Item::resolve(item.path.clone()) == *item {
            items.push(offered);
        } else {
            left_out.push(ImportFailure {
                path: item.path.clone(),
                reason: CHANGED.to_owned(),
            });
        }
    }
    (items, left_out)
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
    items: &[OfferedItem],
) -> Result<Json<ImportProgress>, ApiError> {
    let paths: Vec<String> = items.iter().map(|item| item.path.clone()).collect();
    let granted: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
    let grants: &Grants = &state.0.grants;
    grants.allow(GrantKind::Import, granted.iter().cloned())?;
    let started: Result<Json<ImportProgress>, ApiError> = start_import(
        Scoped(state.clone()),
        Json(ImportRequest {
            parent,
            replaces: None,
            paths,
        }),
    )
    .await;
    if started.is_err() {
        grants.take_all(GrantKind::Import, &granted)?;
        return started;
    }
    // Windows Recent may name an item by the path it was sent with.
    let sent = items.iter().filter_map(|item| item.sent_as.as_ref());
    state.imported_sources()?.extend(sent.map(PathBuf::from));
    started
}

/// The user declined, or was told nothing can be added: the batch is forgotten, the files stay.
pub(super) async fn decline_handoff(
    State(state): State<AppState>,
    Json(answer): Json<HandoffAnswer>,
) -> Result<StatusCode, ApiError> {
    state.0.handoffs.take(&answer.id)?;
    Ok(StatusCode::NO_CONTENT)
}
