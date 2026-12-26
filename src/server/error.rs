//! How a failure becomes an HTTP answer, and running blocking vault work off the runtime.

use anyhow::anyhow;
use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use fortress_core::index::IndexError;
use fortress_core::journal;
use fortress_core::vault::VaultError;

const INTERNAL: &str = "Something went wrong inside Fortress.";

pub(super) fn internal(message: &str) -> ApiError {
    ApiError(VaultError::Internal(anyhow!(message.to_owned())))
}

pub(super) struct ApiError(pub(super) VaultError);

impl ApiError {
    /// What the user is told; the cause of an internal failure goes to the journal.
    pub(super) fn reason(&self) -> String {
        if let VaultError::Internal(error) = &self.0 {
            journal::error(&format!("request failed: {}", journal::reason(error)));
            return INTERNAL.to_owned();
        }
        self.0.to_string()
    }
}

impl From<VaultError> for ApiError {
    fn from(error: VaultError) -> Self {
        Self(error)
    }
}

impl From<ApiError> for VaultError {
    fn from(error: ApiError) -> Self {
        error.0
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        Self(VaultError::Internal(error))
    }
}

/// Tells the page which choice to offer for a vault older than this PC last saw.
const OLDER_COPY_CODE: &str = "olderCopy";

#[derive(Serialize)]
struct ErrorBody {
    error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<&'static str>,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status: StatusCode = match &self.0 {
            VaultError::Index(IndexError::NotFound) => StatusCode::NOT_FOUND,
            VaultError::NotInitialized
            | VaultError::AlreadyInitialized
            | VaultError::NewerFormat
            | VaultError::OlderCopy(_)
            | VaultError::Index(IndexError::NameTaken(_)) => StatusCode::CONFLICT,
            VaultError::Locked => StatusCode::LOCKED,
            VaultError::WrongPassword => StatusCode::UNAUTHORIZED,
            VaultError::WeakPassword | VaultError::Rejected(_) | VaultError::Index(_) => {
                StatusCode::BAD_REQUEST
            }
            VaultError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (
            status,
            Json(ErrorBody {
                error: self.reason(),
                code: matches!(self.0, VaultError::OlderCopy(_)).then_some(OLDER_COPY_CODE),
            }),
        )
            .into_response()
    }
}

pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, VaultError> + Send + 'static,
) -> Result<T, ApiError> {
    let outcome: Result<T, VaultError> = tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| ApiError(VaultError::Internal(anyhow!("worker failed: {error}"))))?;
    Ok(outcome?)
}
