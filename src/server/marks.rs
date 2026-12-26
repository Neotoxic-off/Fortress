//! What the user marks items with: stars, tags and folder colors.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::Deserialize;

use super::{ApiError, AppState, blocking};
use fortress_core::index::NodeId;
use fortress_core::vault::Vault;
use fortress_core::vault::marks::{MarkChange, Marks};

pub(super) async fn list_marks(
    State(state): State<AppState>,
) -> Result<Json<BTreeMap<NodeId, Marks>>, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    Ok(Json(blocking(move || vault.marks()).await?))
}

#[derive(Deserialize)]
pub(super) struct MarkRequest {
    ids: Vec<NodeId>,
    change: MarkChange,
}

pub(super) async fn mark_items(
    State(state): State<AppState>,
    Json(request): Json<MarkRequest>,
) -> Result<StatusCode, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    blocking(move || state.start_job(|| vault.mark(&request.ids, request.change))).await?;
    Ok(StatusCode::NO_CONTENT)
}
