//! Confirming it is still the user, by password or Windows Hello, before an action that lets
//! files out of the vault, deletes them for good or weakens its protection. A confirmation holds
//! for `REAUTH_GRACE`, and a lock ends it.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{ApiError, AppState, blocking};
use fortress_core::config::Preferences;
use fortress_core::vault::{Vault, VaultError};

pub(super) const REAUTH_GRACE: Duration = Duration::from_mins(1);
/// The page tells this answer from any other 403 and asks the user to confirm, then retries.
const REAUTH_CODE: &str = "reauth";
const REAUTH_MESSAGE: &str = "Confirm it is you first.";
const HELLO_PROMPT: &str = "Confirm it is you to go on in Fortress.";
const HELLO_REFUSED: &str = "Windows Hello did not confirm it is you.";
const ONE_WAY: &str = "Confirm with the password or with Windows Hello.";

/// Windows Hello, as the server sees it: the page can only ask for it, never answer it.
pub trait Hello: Send + Sync {
    /// True when Windows Hello is set up on this PC for this user.
    fn available(&self) -> bool;
    /// Shows the Windows Hello prompt over the window and waits: true once Windows verified the
    /// user. It blocks, so call it on a blocking thread.
    fn verify(&self, message: &str) -> anyhow::Result<bool>;
}

#[derive(Serialize)]
struct ReauthRequired {
    error: &'static str,
    code: &'static str,
}

pub(super) fn reauth_required() -> Response {
    let body: ReauthRequired = ReauthRequired {
        error: REAUTH_MESSAGE,
        code: REAUTH_CODE,
    };
    (StatusCode::FORBIDDEN, Json(body)).into_response()
}

/// True when `next` protects less than `current`: a longer auto-lock, screen capture allowed, or
/// update checks off, which leaves known flaws unfixed.
pub(super) fn weakens(current: Preferences, next: Preferences) -> bool {
    u8::from(next.auto_lock_minutes) > u8::from(current.auto_lock_minutes)
        || (current.content_protection && !next.content_protection)
        || (current.check_updates && !next.check_updates)
}

/// Lets the request through only within the grace of a confirmation.
pub(super) async fn require_reauth(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    match state.reauthenticated() {
        Ok(true) => next.run(request).await,
        Ok(false) => reauth_required(),
        Err(error) => error.into_response(),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ReauthStatus {
    /// Windows Hello can confirm, so the page offers it beside the password.
    hello: bool,
    /// A confirmation still holds: the page may go on without asking.
    fresh: bool,
}

/// The page copies text it shows only once this agrees, which the gate allows only within the
/// grace of the user's confirmation: the copy itself is made by the page, so this is the step
/// that holds it back.
pub(super) async fn allow_copy() -> StatusCode {
    StatusCode::NO_CONTENT
}

pub(super) async fn reauth_status(
    State(state): State<AppState>,
) -> Result<Json<ReauthStatus>, ApiError> {
    let hello: Arc<dyn Hello> = Arc::clone(&state.0.hello);
    let available: bool = blocking(move || Ok(hello.available())).await?;
    Ok(Json(ReauthStatus {
        hello: available,
        fresh: state.reauthenticated()?,
    }))
}

/// Exactly one way: `{"password": "..."}` or `{"hello": true}`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReauthRequest {
    password: Option<String>,
    #[serde(default)]
    hello: bool,
}

pub(super) async fn reauthenticate(
    State(state): State<AppState>,
    Json(request): Json<ReauthRequest>,
) -> Result<StatusCode, ApiError> {
    match (request.password, request.hello) {
        (Some(password), false) => confirm_password(&state, Zeroizing::new(password)).await?,
        (None, true) => confirm_with_hello(&state).await?,
        _ => return Err(ApiError(VaultError::Rejected(ONE_WAY.to_owned()))),
    }
    state.record_reauth()?;
    Ok(StatusCode::NO_CONTENT)
}

async fn confirm_password(state: &AppState, password: Zeroizing<String>) -> Result<(), ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    blocking(move || vault.verify_password(&password)).await
}

async fn confirm_with_hello(state: &AppState) -> Result<(), ApiError> {
    let hello: Arc<dyn Hello> = Arc::clone(&state.0.hello);
    let verified: bool =
        blocking(move || hello.verify(HELLO_PROMPT).map_err(VaultError::Internal)).await?;
    if verified {
        Ok(())
    } else {
        Err(ApiError(VaultError::Rejected(HELLO_REFUSED.to_owned())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fortress_core::config::AutoLockMinutes;

    fn with_auto_lock(minutes: u8) -> Result<Preferences, String> {
        Ok(Preferences {
            auto_lock_minutes: AutoLockMinutes::try_from(minutes)?,
            ..Preferences::default()
        })
    }

    #[test]
    fn weakens_with_a_longer_auto_lock_only() -> Result<(), String> {
        let five: Preferences = with_auto_lock(5)?;
        assert_eq!(
            [1, 5, 15, 30].map(|minutes| with_auto_lock(minutes).map(|next| weakens(five, next))),
            [Ok(false), Ok(false), Ok(true), Ok(true)]
        );
        Ok(())
    }

    #[test]
    fn weakens_when_capture_protection_or_update_checks_go_off_not_on() {
        let on: Preferences = Preferences::default();
        let protection_off: Preferences = Preferences {
            content_protection: false,
            ..on
        };
        let updates_off: Preferences = Preferences {
            check_updates: false,
            ..on
        };
        assert_eq!(
            [
                weakens(on, protection_off),
                weakens(on, updates_off),
                weakens(protection_off, on),
                weakens(updates_off, on),
                weakens(on, on),
            ],
            [true, true, false, false, false]
        );
    }
}
