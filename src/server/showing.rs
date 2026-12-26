//! Show Only These: the window may read the chosen files and nothing else until the vault locks.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use serde::Deserialize;

use super::{ApiError, AppState, blocking, internal};
use fortress_core::index::{IndexError, Node, NodeId, NodeKind, split_extension};
use fortress_core::vault::{Vault, VaultError};

#[derive(Deserialize)]
pub(super) struct ShowRequest {
    ids: Vec<NodeId>,
}

pub(super) async fn show_only(
    State(state): State<AppState>,
    Json(request): Json<ShowRequest>,
) -> Result<StatusCode, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    blocking(move || {
        state.while_idle(|| {
            if request.ids.is_empty() {
                return Err(VaultError::Rejected("Choose what to show.".to_owned()));
            }
            if shown_nodes(&vault, &request.ids)?.len() != request.ids.len() {
                return Err(IndexError::NotFound.into());
            }
            *state
                .0
                .shown
                .write()
                .map_err(|_| internal("shown files lock poisoned"))? = request.ids;
            Ok(())
        })
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The files of `ids`, in that order. Names, folders and dates stay out: whoever holds the window
/// sees "Item 1.jpg". The extension stays, since the viewer reads the format from it.
pub(super) fn shown_nodes(vault: &Vault, ids: &[NodeId]) -> Result<Vec<Node>, VaultError> {
    let mut nodes: std::collections::BTreeMap<NodeId, Node> = vault
        .nodes()?
        .into_iter()
        .map(|node| (node.id.clone(), node))
        .collect();
    Ok(ids
        .iter()
        .filter_map(|id| nodes.remove(id))
        .filter_map(|node| match node.kind {
            NodeKind::File { size, mime, .. } => Some((node.id, node.name, size, mime)),
            NodeKind::Folder => None,
        })
        .enumerate()
        .map(|(index, (id, name, size, mime))| Node {
            id,
            parent: None,
            name: format!("Item {}{}", index + 1, split_extension(&name).1),
            modified: 0,
            kind: NodeKind::File {
                size,
                mime,
                taken: None,
                hash: None,
                zone: None,
            },
            trashed: None,
        })
        .collect())
}

/// What the page needs to show `shown` and to lock; whatever is not listed is refused.
pub(super) fn allows(shown: &[NodeId], request: &Request) -> bool {
    let path: &str = request.uri().path();
    let of_shown = |prefix: &str| {
        path.strip_prefix(prefix)
            .is_some_and(|id| shown.iter().any(|shown| shown.as_str() == id))
    };
    match *request.method() {
        Method::GET => {
            matches!(
                path,
                "/" | "/favicon.svg" | "/api/status" | "/api/preferences" | "/api/nodes"
            ) || path.starts_with("/css/")
                || path.starts_with("/js/")
                || path.starts_with("/art/")
                || of_shown("/api/thumbs/")
                // No query: `?download=true` is the one that hands out a copy.
                || (of_shown("/api/files/") && request.uri().query().is_none())
        }
        Method::POST => path == "/api/lock",
        // The page stores the thumbnail it makes of a video it shows.
        Method::PUT => of_shown("/api/thumbs/"),
        _ => false,
    }
}
