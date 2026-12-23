//! Windows Recent shortcuts to originals an import erased: counted, then removed on request.

use std::path::PathBuf;

use axum::Json;
use axum::extract::State;
use serde::Serialize;

use super::{ApiError, AppState, blocking};
use crate::recent;

#[derive(Serialize)]
pub(super) struct ShortcutCount {
    count: usize,
}

/// Windows Recent and the items imported since unlock; `None` without a Recent folder.
fn cleanup_scope(state: &AppState) -> Result<Option<(PathBuf, Vec<PathBuf>)>, ApiError> {
    let sources: Vec<PathBuf> = state.imported_sources()?.clone();
    Ok(state
        .0
        .recent_folder
        .clone()
        .map(|folder| (folder, sources)))
}

pub(super) async fn count_shortcuts(
    State(state): State<AppState>,
) -> Result<Json<ShortcutCount>, ApiError> {
    let Some((folder, sources)) = cleanup_scope(&state)? else {
        return Ok(Json(ShortcutCount { count: 0 }));
    };
    let count: usize =
        blocking(move || Ok(recent::stale_shortcuts(&folder, &sources)?.len())).await?;
    Ok(Json(ShortcutCount { count }))
}

/// Removes them and forgets the imported items, so the offer is made once.
pub(super) async fn remove_shortcuts(
    State(state): State<AppState>,
) -> Result<Json<ShortcutCount>, ApiError> {
    let Some((folder, sources)) = cleanup_scope(&state)? else {
        return Ok(Json(ShortcutCount { count: 0 }));
    };
    let count: usize =
        blocking(move || Ok(recent::remove_stale_shortcuts(&folder, &sources)?)).await?;
    state.imported_sources()?.clear();
    Ok(Json(ShortcutCount { count }))
}
