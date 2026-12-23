//! The saved preferences, which also apply screen-capture protection to the window.

use std::sync::RwLockWriteGuard;

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};

use super::reauth::{reauth_required, weakens};
use super::{ApiError, AppState, internal};
use fortress_core::config::Preferences;
use fortress_core::vault::VaultError;

pub(super) async fn read_preferences(
    State(state): State<AppState>,
) -> Result<Json<Preferences>, ApiError> {
    Ok(Json(state.preferences()?))
}

/// Parsed by hand: axum answers 422 to a well-formed body with a bad value, and this API uses 400.
fn parse_preferences(body: &[u8]) -> Result<Preferences, ApiError> {
    serde_json::from_slice(body).map_err(|_| {
        ApiError(VaultError::Rejected(
            "Those preferences are not valid.".to_owned(),
        ))
    })
}

/// Weaker protection needs the user's confirmation once a vault exists: before that there is
/// nothing to protect, and no password to confirm with.
pub(super) async fn store_preferences(
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let preferences: Preferences = parse_preferences(&body)?;
    // One lock over file, memory and window, so concurrent saves cannot end up disagreeing.
    let mut current: RwLockWriteGuard<'_, Preferences> = state
        .0
        .preferences
        .write()
        .map_err(|_| internal("preferences lock poisoned"))?;
    let has_vault: bool = state.vault().is_ok_and(|vault| vault.is_initialized());
    if has_vault && weakens(*current, preferences) && !state.reauthenticated()? {
        return Ok(reauth_required());
    }
    state
        .0
        .config
        .update(|config| config.preferences = preferences)?;
    *current = preferences;
    (state.0.protect_window)(preferences.content_protection);
    drop(current);
    Ok(Json(preferences).into_response())
}
