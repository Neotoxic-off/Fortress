//! Checking for a newer Fortress and installing it, in the background; the page asks where that
//! stands and shows the patch notes.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use axum::Json;
use axum::extract::State;
use serde::Serialize;

use super::{ApiError, AppState, Platform, internal};
use crate::update::{self, Release, Source, Version};
use fortress_core::journal;
use fortress_core::vault::VaultError;

const BY_HAND: &str = "On Android, an update is installed from the page of its release.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate,
    Available {
        version: String,
        notes: String,
    },
    /// `total_bytes` is 0 until the signed manifest told the size.
    Installing {
        version: String,
        notes: String,
        done_bytes: u64,
        total_bytes: u64,
    },
    /// In place of this program: it runs from the next start.
    Installed {
        version: String,
        notes: String,
    },
    Failed {
        message: String,
    },
}

struct Progress {
    status: UpdateStatus,
    /// The release on offer, while it is available or being installed.
    offer: Option<Release>,
}

pub struct Updater {
    source: Box<dyn Source>,
    keys: Vec<[u8; 32]>,
    current: Version,
    /// The program an update replaces.
    executable: PathBuf,
    progress: Mutex<Progress>,
}

impl Updater {
    #[must_use]
    pub fn new(
        source: Box<dyn Source>,
        keys: Vec<[u8; 32]>,
        current: Version,
        executable: PathBuf,
    ) -> Self {
        Self {
            source,
            keys,
            current,
            executable,
            progress: Mutex::new(Progress {
                status: UpdateStatus::Idle,
                offer: None,
            }),
        }
    }

    fn progress(&self) -> Result<MutexGuard<'_, Progress>, ApiError> {
        self.progress
            .lock()
            .map_err(|_| internal("update lock poisoned"))
    }

    fn status(&self) -> Result<UpdateStatus, ApiError> {
        Ok(self.progress()?.status.clone())
    }

    /// Marks a check as started; false while one runs, or once an update is being installed.
    fn begin_check(&self) -> Result<bool, ApiError> {
        let mut progress: MutexGuard<'_, Progress> = self.progress()?;
        if matches!(
            progress.status,
            UpdateStatus::Checking
                | UpdateStatus::Installing { .. }
                | UpdateStatus::Installed { .. }
        ) {
            return Ok(false);
        }
        progress.status = UpdateStatus::Checking;
        Ok(true)
    }

    async fn check(&self) {
        let outcome: anyhow::Result<Release> = update::latest_release(self.source.as_ref()).await;
        let next: Progress = match outcome {
            Ok(release) if release.version > self.current => Progress {
                status: UpdateStatus::Available {
                    version: release.version.to_string(),
                    notes: release.notes.clone(),
                },
                offer: Some(release),
            },
            Ok(_) => Progress {
                status: UpdateStatus::UpToDate,
                offer: None,
            },
            Err(error) => failed("Could not check for updates", &error),
        };
        self.settle(next);
    }

    /// The release to install, now marked as installing; none unless one is available.
    fn begin_install(&self) -> Result<Option<Release>, ApiError> {
        let mut progress: MutexGuard<'_, Progress> = self.progress()?;
        let (UpdateStatus::Available { version, notes }, Some(release)) =
            (progress.status.clone(), progress.offer.clone())
        else {
            return Ok(None);
        };
        progress.status = UpdateStatus::Installing {
            version,
            notes,
            done_bytes: 0,
            total_bytes: 0,
        };
        Ok(Some(release))
    }

    /// Notes how much of the update arrived.
    fn note_download(&self, done: u64, total: u64) {
        match self.progress.lock() {
            Ok(mut progress) => {
                if let UpdateStatus::Installing {
                    done_bytes,
                    total_bytes,
                    ..
                } = &mut progress.status
                {
                    (*done_bytes, *total_bytes) = (done, total);
                }
            }
            Err(_) => journal::error("update lock poisoned"),
        }
    }

    async fn install(&self, release: Release) {
        let next: Progress = match self.download_and_replace(&release).await {
            Ok(()) => Progress {
                status: UpdateStatus::Installed {
                    version: release.version.to_string(),
                    notes: release.notes,
                },
                offer: None,
            },
            Err(error) => failed("Could not install the update", &error),
        };
        self.settle(next);
    }

    async fn download_and_replace(&self, release: &Release) -> anyhow::Result<()> {
        let executable: Vec<u8> =
            update::download(self.source.as_ref(), release, &self.keys, &|done, total| {
                self.note_download(done, total);
            })
            .await?;
        let path: PathBuf = self.executable.clone();
        tokio::task::spawn_blocking(move || update::install(&path, &executable)).await??;
        Ok(())
    }

    fn settle(&self, next: Progress) {
        match self.progress.lock() {
            Ok(mut progress) => *progress = next,
            Err(_) => journal::error("update lock poisoned"),
        }
    }
}

fn failed(what: &str, error: &anyhow::Error) -> Progress {
    journal::error(&format!("{what}: {error:#}"));
    Progress {
        status: UpdateStatus::Failed {
            message: format!("{what}: {error:#}."),
        },
        offer: None,
    }
}

impl AppState {
    /// Starts a check in the background unless one runs already. Needs the server's runtime.
    pub fn check_for_update(&self) {
        if let Err(ApiError(error)) = self.start_update_check() {
            journal::error(&format!("could not start an update check: {error}"));
        }
    }

    fn start_update_check(&self) -> Result<(), ApiError> {
        let updater: Arc<Updater> = Arc::clone(&self.0.updater);
        if updater.begin_check()? {
            tokio::spawn(async move { updater.check().await });
        }
        Ok(())
    }
}

pub(super) async fn read_update(
    State(state): State<AppState>,
) -> Result<Json<UpdateStatus>, ApiError> {
    Ok(Json(state.0.updater.status()?))
}

pub(super) async fn check_update(
    State(state): State<AppState>,
) -> Result<Json<UpdateStatus>, ApiError> {
    state.start_update_check()?;
    Ok(Json(state.0.updater.status()?))
}

pub(super) async fn install_update(
    State(state): State<AppState>,
) -> Result<Json<UpdateStatus>, ApiError> {
    if state.0.platform == Platform::Android {
        return Err(ApiError(VaultError::Rejected(BY_HAND.to_owned())));
    }
    let updater: Arc<Updater> = Arc::clone(&state.0.updater);
    let Some(release) = updater.begin_install()? else {
        return Err(ApiError(VaultError::Rejected(
            "No update is waiting to be installed.".to_owned(),
        )));
    };
    tokio::spawn(async move { updater.install(release).await });
    Ok(Json(state.0.updater.status()?))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::update::current_version;
    use crate::update::tests::{EXECUTABLE, FakeSource, public_keys};
    use fortress_core::testing::{ScratchDir, TestResult};

    fn updater(source: FakeSource, scratch: &ScratchDir) -> anyhow::Result<Updater> {
        Ok(Updater::new(
            Box::new(source),
            public_keys().to_vec(),
            current_version()?,
            scratch.0.join("fortress.exe"),
        ))
    }

    #[tokio::test]
    async fn check_of_the_running_version_is_up_to_date() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let tag: String = format!("v{}", env!("CARGO_PKG_VERSION"));
        let updater: Updater = updater(FakeSource::offering(&tag, EXECUTABLE), &scratch)?;
        assert!(updater.begin_check().map_err(VaultError::from)?);
        updater.check().await;
        assert_eq!(
            updater.status().map_err(VaultError::from)?,
            UpdateStatus::UpToDate
        );
        assert!(updater.begin_install().map_err(VaultError::from)?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn check_of_an_older_release_is_up_to_date() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let updater: Updater = updater(FakeSource::offering("v0.0.1", EXECUTABLE), &scratch)?;
        updater.begin_check().map_err(VaultError::from)?;
        updater.check().await;
        assert_eq!(
            updater.status().map_err(VaultError::from)?,
            UpdateStatus::UpToDate
        );
        Ok(())
    }

    #[tokio::test]
    async fn install_tells_how_much_arrived() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let updater: Updater = updater(FakeSource::offering("v99.0.0", EXECUTABLE), &scratch)?;
        updater.note_download(1, 2);
        let before: UpdateStatus = updater.status().map_err(VaultError::from)?;
        updater.begin_check().map_err(VaultError::from)?;
        updater.check().await;
        updater.begin_install().map_err(VaultError::from)?;
        updater.note_download(10, 20);
        let during: serde_json::Value =
            serde_json::to_value(updater.status().map_err(VaultError::from)?)?;
        assert_eq!(before, UpdateStatus::Idle);
        assert_eq!(
            (&during["doneBytes"], &during["totalBytes"]),
            (&serde_json::json!(10), &serde_json::json!(20))
        );
        Ok(())
    }

    #[tokio::test]
    async fn install_that_cannot_write_fails_and_drops_the_offer() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let mut updater: Updater = updater(FakeSource::offering("v99.0.0", EXECUTABLE), &scratch)?;
        updater.executable = scratch.0.join("missing").join("fortress.exe");
        updater.begin_check().map_err(VaultError::from)?;
        updater.check().await;
        let release: Release = updater
            .begin_install()
            .map_err(VaultError::from)?
            .ok_or("no offer")?;
        updater.install(release).await;
        assert!(matches!(
            updater.status().map_err(VaultError::from)?,
            UpdateStatus::Failed { message } if message.starts_with("Could not install the update")
        ));
        assert!(updater.begin_install().map_err(VaultError::from)?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn check_without_an_answer_fails_with_a_message() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let updater: Updater = updater(FakeSource(HashMap::new()), &scratch)?;
        updater.begin_check().map_err(VaultError::from)?;
        updater.check().await;
        assert!(matches!(
            updater.status().map_err(VaultError::from)?,
            UpdateStatus::Failed { message } if message.starts_with("Could not check for updates")
        ));
        Ok(())
    }

    #[tokio::test]
    async fn no_check_starts_once_an_update_is_installed() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        std::fs::write(scratch.0.join("fortress.exe"), b"old")?;
        let updater: Updater = updater(FakeSource::offering("v99.0.0", EXECUTABLE), &scratch)?;
        updater.begin_check().map_err(VaultError::from)?;
        updater.check().await;
        let release: Release = updater
            .begin_install()
            .map_err(VaultError::from)?
            .ok_or("no offer")?;
        updater.install(release).await;
        assert!(matches!(
            updater.status().map_err(VaultError::from)?,
            UpdateStatus::Installed { .. }
        ));
        assert!(!updater.begin_check().map_err(VaultError::from)?);
        Ok(())
    }
}
