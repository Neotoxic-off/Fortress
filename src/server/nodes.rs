//! The vault's tree: listing, creating, renaming, moving, trashing, restoring and purging items.

use std::sync::Arc;

use axum::Json;
use axum::extract::Path;
use axum::http::StatusCode;
use serde::Deserialize;

use super::folders::Scoped;
use super::showing::shown_nodes;
use super::{ApiError, AppState, blocking};
use fortress_core::index::{Node, NodeId};
use fortress_core::vault::{Vault, VaultError};

/// The item a path names. The path may name its shared folder too (`Scoped`).
#[derive(Deserialize)]
pub(super) struct ItemPath {
    pub id: NodeId,
}

pub(super) async fn list_nodes(Scoped(state): Scoped) -> Result<Json<Vec<Node>>, ApiError> {
    let (vault, shown): (Arc<Vault>, Vec<NodeId>) = (state.vault()?, state.shown()?);
    Ok(Json(if shown.is_empty() {
        vault.nodes()?
    } else {
        shown_nodes(&vault, &shown)?
    }))
}

#[derive(Deserialize)]
pub(super) struct CreateFolderRequest {
    parent: Option<NodeId>,
    name: String,
}

pub(super) async fn create_folder(
    Scoped(state): Scoped,
    Json(request): Json<CreateFolderRequest>,
) -> Result<Json<Node>, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    Ok(Json(
        blocking(move || vault.create_folder(request.parent.as_ref(), &request.name)).await?,
    ))
}

#[derive(Deserialize)]
pub(super) struct RenameRequest {
    name: String,
}

pub(super) async fn rename(
    Scoped(state): Scoped,
    Path(ItemPath { id }): Path<ItemPath>,
    Json(request): Json<RenameRequest>,
) -> Result<Json<Node>, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    Ok(Json(
        blocking(move || vault.rename(&id, &request.name)).await?,
    ))
}

#[derive(Deserialize)]
pub(super) struct MoveRequest {
    ids: Vec<NodeId>,
    parent: Option<NodeId>,
}

pub(super) async fn move_nodes(
    Scoped(state): Scoped,
    Json(request): Json<MoveRequest>,
) -> Result<StatusCode, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    blocking(move || vault.move_nodes(&request.ids, request.parent.as_ref())).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct ItemsRequest {
    ids: Vec<NodeId>,
}

type ItemsChange = fn(&Vault, &[NodeId]) -> Result<(), VaultError>;

async fn change_items(
    state: &AppState,
    request: ItemsRequest,
    change: ItemsChange,
) -> Result<StatusCode, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    blocking(move || change(&vault, &request.ids)).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn trash_nodes(
    Scoped(state): Scoped,
    Json(request): Json<ItemsRequest>,
) -> Result<StatusCode, ApiError> {
    change_items(&state, request, Vault::trash).await
}

pub(super) async fn restore_nodes(
    Scoped(state): Scoped,
    Json(request): Json<ItemsRequest>,
) -> Result<StatusCode, ApiError> {
    change_items(&state, request, Vault::restore).await
}

pub(super) async fn purge_nodes(
    Scoped(state): Scoped,
    Json(request): Json<ItemsRequest>,
) -> Result<StatusCode, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    blocking(move || state.start_job(|| vault.purge(&request.ids))).await?;
    Ok(StatusCode::NO_CONTENT)
}
