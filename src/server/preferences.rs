//! The saved preferences, which also apply screen-capture protection to the window.

use std::sync::{Arc, RwLockWriteGuard};

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};

use super::reauth::{reauth_required, weakens};
use super::{ApiError, AppState, internal};
use fortress_core::config::Preferences;
use fortress_core::vault::{Vault, VaultError};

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

/// Once a vault exists, its protection lives in it: a change needs it unlocked, and a weaker one
/// the user's confirmation. `config.json` keeps the rest, and the protection only while no
/// vault exists yet, for the first one to take over.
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
    // An open vault counts even when its header was moved away meanwhile.
    let vault: Option<Arc<Vault>> = state
        .vault()
        .ok()
        .filter(|vault| vault.is_initialized() || vault.is_unlocked().unwrap_or(true));
    if let Some(vault) = &vault
        && preferences.protection() != current.protection()
    {
        if !vault.is_unlocked()? {
            return Err(ApiError(VaultError::Locked));
        }
        if weakens(*current, preferences) && !state.reauthenticated()? {
            return Ok(reauth_required());
        }
        vault.save_protection(preferences.protection())?;
    }
    state.0.config.update(|config| {
        config.preferences = match vault {
            Some(_) => preferences.with_protection(config.preferences.protection()),
            None => preferences,
        };
    })?;
    *current = preferences;
    (state.0.protect_window)(preferences.content_protection);
    drop(current);
    Ok(Json(preferences).into_response())
}
