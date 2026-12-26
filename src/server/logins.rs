//! The passwords of the vault. The list says nothing secret; a secret leaves one field at a
//! time, only within the grace of the user's confirmation, and a copy is made here rather than
//! by the page, so Windows keeps no trace of it and it is taken back.

use std::path::PathBuf;
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, anyhow};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{ApiError, AppState, blocking};
use crate::grants::GrantKind;
use crate::secrets::keyed_hash;
use fortress_core::generator::{self, Recipe};
use fortress_core::index::NodeId;
use fortress_core::journal;
use fortress_core::login_import::{self, Export};
use fortress_core::otp::Otp;
use fortress_core::repair::wipe_file;
use fortress_core::secret::Secret;
use fortress_core::vault::logins::{LoginChange, LoginField, LoginSummary, PastPassword};
use fortress_core::vault::{Vault, VaultError};

/// How long a copied secret stays in the clipboard.
const COPY_LIFE: Duration = Duration::from_secs(30);
/// How often it is tried, `COPY_LIFE` apart, when another program holds the clipboard.
const CLEAR_TRIES: u32 = 10;

pub(super) async fn list_logins(
    State(state): State<AppState>,
) -> Result<Json<Vec<LoginSummary>>, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    Ok(Json(blocking(move || vault.logins()).await?))
}

#[derive(Deserialize)]
pub(super) struct SaveRequest {
    /// The login to change; a new one without it.
    id: Option<NodeId>,
    fields: LoginChange,
}

#[derive(Serialize)]
pub(super) struct Saved {
    id: NodeId,
}

pub(super) async fn save_login(
    State(state): State<AppState>,
    Json(request): Json<SaveRequest>,
) -> Result<Json<Saved>, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    let id: NodeId = blocking(move || {
        let otp: Option<&Secret> = request.fields.get(&LoginField::Otp);
        if let Some(otp) = otp.filter(|otp| !otp.as_str().is_empty()) {
            Otp::parse(otp.as_str())?;
        }
        state.start_job(|| vault.save_login(request.id.as_ref(), &request.fields))
    })
    .await?;
    Ok(Json(Saved { id }))
}

pub(super) async fn delete_login(
    State(state): State<AppState>,
    Path(id): Path<NodeId>,
) -> Result<StatusCode, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    blocking(move || state.start_job(|| vault.delete_login(&id))).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
pub(super) struct Revealed {
    value: Secret,
}

pub(super) async fn reveal_field(
    State(state): State<AppState>,
    Path((id, field)): Path<(NodeId, LoginField)>,
) -> Result<Json<Revealed>, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    let value: Secret = blocking(move || vault.login_field(&id, field)).await?;
    Ok(Json(Revealed { value }))
}

pub(super) async fn past_passwords(
    State(state): State<AppState>,
    Path(id): Path<NodeId>,
) -> Result<Json<Vec<PastPassword>>, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    Ok(Json(blocking(move || vault.past_passwords(&id)).await?))
}

#[derive(Serialize)]
pub(super) struct OneTimeCode {
    code: Secret,
    /// Seconds it still holds, out of `period`.
    remaining: u64,
    period: u64,
}

fn code_of(vault: &Vault, id: &NodeId) -> Result<OneTimeCode, VaultError> {
    let otp: Otp = Otp::parse(vault.login_field(id, LoginField::Otp)?.as_str())?;
    let now: u64 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("the system clock is set before 1970")?
        .as_secs();
    Ok(OneTimeCode {
        code: Secret::new(otp.code(now, &keyed_hash)?),
        remaining: otp.remaining(now),
        period: otp.period(),
    })
}

pub(super) async fn one_time_code(
    State(state): State<AppState>,
    Path(id): Path<NodeId>,
) -> Result<Json<OneTimeCode>, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    Ok(Json(blocking(move || code_of(&vault, &id)).await?))
}

/// What may be copied: a field, or the code made from the one-time code secret, never that secret.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Copied {
    Username,
    Password,
    Website,
    Notes,
    Code,
}

pub(super) async fn copy_field(
    State(state): State<AppState>,
    Path((id, what)): Path<(NodeId, Copied)>,
) -> Result<StatusCode, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    let text: Secret = blocking(move || match what {
        Copied::Username => vault.login_field(&id, LoginField::Username),
        Copied::Password => vault.login_field(&id, LoginField::Password),
        Copied::Website => vault.login_field(&id, LoginField::Website),
        Copied::Notes => vault.login_field(&id, LoginField::Notes),
        Copied::Code => code_of(&vault, &id).map(|code| code.code),
    })
    .await?;
    copy_for_a_while(&state, text).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Copies `text`, and takes it back after `COPY_LIFE` or when the vault locks.
async fn copy_for_a_while(state: &AppState, text: Secret) -> Result<(), ApiError> {
    let copying: AppState = state.clone();
    let copied: u32 = blocking(move || copying.copy_secret(&text)).await?;
    let later: AppState = state.clone();
    tokio::spawn(async move {
        for _ in 0..CLEAR_TRIES {
            tokio::time::sleep(COPY_LIFE).await;
            let clearing: AppState = later.clone();
            let cleared: Result<(), ApiError> =
                blocking(move || Ok(clearing.take_back_copy(Some(copied))?)).await;
            if cleared.is_ok() {
                return;
            }
            journal::error("a copied password was not cleared from the clipboard yet");
        }
    });
    Ok(())
}

impl AppState {
    fn copied(&self) -> anyhow::Result<MutexGuard<'_, Option<u32>>> {
        self.0
            .copied
            .lock()
            .map_err(|_| anyhow!("copied secret lock poisoned"))
    }

    /// Copies one secret at a time, and none once the vault is locked: a lock takes back what
    /// was copied before it, under the same guard.
    fn copy_secret(&self, text: &Secret) -> Result<u32, VaultError> {
        let mut last: MutexGuard<'_, Option<u32>> = self.copied()?;
        let vault: Arc<Vault> = self.vault().map_err(|error| error.0)?;
        if !vault.is_unlocked()? {
            return Err(VaultError::Locked);
        }
        let copied: u32 = self.0.clipboard.copy(text.as_str())?;
        *last = Some(copied);
        Ok(copied)
    }

    /// Empties the clipboard of the last secret copied; only of the copy `expected`, when named.
    /// It stays known until that worked.
    pub(super) fn take_back_copy(&self, expected: Option<u32>) -> anyhow::Result<()> {
        let mut last: MutexGuard<'_, Option<u32>> = self.copied()?;
        let Some(copied) = last.filter(|copied| expected.is_none_or(|one| one == *copied)) else {
            return Ok(());
        };
        self.0.clipboard.clear(copied)?;
        *last = None;
        Ok(())
    }

    /// The app is closing: nothing would take a copied secret back later.
    pub fn forget_copied_secret(&self) {
        if let Err(error) = self.take_back_copy(None) {
            journal::error(&format!(
                "a copied password stays in the clipboard: {error:#}"
            ));
        }
    }
}

pub(super) async fn generate_password(
    Json(recipe): Json<Recipe>,
) -> Result<Json<Revealed>, ApiError> {
    Ok(Json(Revealed {
        value: generator::generate(recipe)?,
    }))
}

#[derive(Deserialize)]
pub(super) struct ImportRequest {
    path: PathBuf,
}

#[derive(Serialize)]
pub(super) struct Imported {
    found: usize,
    added: usize,
    /// Entries that are no login, such as cards.
    skipped: usize,
}

const NOT_PICKED: &str = "Choose the file with the file picker.";

/// Reads the export of another password manager, which stays where it is until `wipe_export`.
pub(super) async fn import_logins(
    State(state): State<AppState>,
    Json(request): Json<ImportRequest>,
) -> Result<Json<Imported>, ApiError> {
    if !state.0.grants.contains(GrantKind::Logins, &request.path)? {
        return Err(ApiError(VaultError::Rejected(NOT_PICKED.to_owned())));
    }
    let vault: Arc<Vault> = state.vault()?;
    let importing: AppState = state.clone();
    let paths: [PathBuf; 1] = [request.path];
    let read: PathBuf = paths[0].clone();
    let imported: Imported = blocking(move || {
        let Export { logins, skipped } = login_import::parse(&read_export(&read)?)?;
        Ok(Imported {
            found: logins.len(),
            added: importing.start_job(|| vault.import_logins(&logins))?,
            skipped,
        })
    })
    .await?;
    // Only now may it be erased.
    state.0.grants.take_all(GrantKind::Logins, &paths)?;
    state.0.grants.allow(GrantKind::ImportedLogins, paths)?;
    Ok(Json(imported))
}

fn read_export(path: &std::path::Path) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    use std::io::Read;
    let file: std::fs::File = std::fs::File::open(path)?;
    let length: u64 = file.metadata()?.len();
    if length > login_import::MOST_BYTES {
        return Err(VaultError::Rejected("That file is too large.".to_owned()));
    }
    // The whole room at once: a buffer that grew would leave copies behind in memory.
    let room: usize = usize::try_from(length).map_err(anyhow::Error::from)? + 1;
    let mut content: Zeroizing<Vec<u8>> = Zeroizing::new(Vec::with_capacity(room));
    file.take(length).read_to_end(&mut content)?;
    Ok(content)
}

/// Erases the export just imported: it holds every password in plain text.
pub(super) async fn wipe_export(
    State(state): State<AppState>,
    Json(request): Json<ImportRequest>,
) -> Result<StatusCode, ApiError> {
    let paths: [PathBuf; 1] = [request.path];
    if !state.0.grants.take_all(GrantKind::ImportedLogins, &paths)? {
        return Err(ApiError(VaultError::Rejected(NOT_PICKED.to_owned())));
    }
    blocking(move || paths.iter().try_for_each(|path| Ok(wipe_file(path)?))).await?;
    Ok(StatusCode::NO_CONTENT)
}
