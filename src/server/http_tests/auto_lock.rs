//! Locking the vault on its own: the window stops calling, Windows sees no input, or the user
//! leaves the PC.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Fallible, Reply, Server, VaultState};
use crate::server::ApiError;
use fortress_core::testing::{PASSWORD, ScratchDir, TestResult, import};
use fortress_core::vault::Vault;

/// Past the default 5-minute delay plus the 1-minute grace.
const ABANDONED: Duration = Duration::from_secs(6 * 60 + 1);

impl Server {
    /// Pretends the window's last request was `ago`, without waiting for it.
    fn last_request_was(&self, ago: Duration) -> Fallible<()> {
        let past: Instant = Instant::now()
            .checked_sub(ago)
            .ok_or("the clock cannot go back that far")?;
        self.state.record_request(past);
        Ok(())
    }

    /// An import of a copy of a vault file, waiting for "Skip them?"; returns the copy.
    fn ask_about_a_copy(&self) -> Fallible<(ScratchDir, PathBuf)> {
        let vault: Arc<Vault> = self.state.vault().map_err(|error| error.0)?;
        let scratch: ScratchDir = ScratchDir::new()?;
        import(&vault, &scratch, "first.txt", b"same bytes")?;
        let copy: PathBuf = scratch.0.join("copy.txt");
        fs::write(&copy, b"same bytes")?;
        self.state
            .0
            .importer
            .hold_for_answer(&vault, copy.clone())?;
        Ok((scratch, copy))
    }

    async fn unlocked(&self) -> Fallible<bool> {
        let status: Value = self.get("/api/status").await?.json()?;
        status["unlocked"]
            .as_bool()
            .ok_or_else(|| "no unlocked flag".into())
    }
}

#[tokio::test]
async fn preferences_with_an_unoffered_auto_lock_are_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let bad: Value = json!({ "theme": "rose", "viewMode": "grid", "contentProtection": true, "sort": { "key": "name", "direction": "ascending" }, "autoLockMinutes": 10, "checkUpdates": true, "animatedBackground": true });
    let reply: Reply = server.put("/api/preferences", bad).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        server.get("/api/preferences").await?.json::<Value>()?["autoLockMinutes"],
        5
    );
    Ok(())
}

#[tokio::test]
async fn silent_window_past_the_delay_and_grace_locks_the_vault() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.last_request_was(ABANDONED)?;
    let locked: Result<bool, ApiError> = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(true)));
    assert!(!server.unlocked().await?);
    Ok(())
}

#[tokio::test]
async fn auto_lock_forgets_what_imports_took() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let original: PathBuf = server.original("photo.jpg", b"pixels")?;
    server
        .state
        .imported_sources()
        .map_err(|error| error.0)?
        .push(original);
    server.last_request_was(ABANDONED)?;
    let locked: Result<bool, ApiError> = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(true)));
    let forgotten: bool = server
        .state
        .imported_sources()
        .map_err(|error| error.0)?
        .is_empty();
    assert!(forgotten);
    Ok(())
}

#[tokio::test]
async fn silent_window_within_the_delay_and_grace_keeps_the_vault_open() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.last_request_was(Duration::from_secs(5 * 60 + 50))?;
    let locked: Result<bool, ApiError> = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(false)));
    assert!(server.unlocked().await?);
    Ok(())
}

#[tokio::test]
async fn silent_window_follows_the_saved_auto_lock_delay() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let one_minute: Value = json!({ "theme": "rose", "viewMode": "grid", "contentProtection": true, "sort": { "key": "name", "direction": "ascending" }, "autoLockMinutes": 1, "checkUpdates": true, "animatedBackground": true });
    server.put("/api/preferences", one_minute).await?;
    server.last_request_was(Duration::from_secs(2 * 60 + 1))?;
    let locked: Result<bool, ApiError> = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(true)));
    Ok(())
}

#[tokio::test]
async fn request_with_the_session_counts_as_the_window_calling() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.last_request_was(ABANDONED)?;
    server.get("/api/status").await?;
    let locked: Result<bool, ApiError> = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(false)));
    Ok(())
}

#[tokio::test]
async fn request_without_the_session_does_not_count_as_the_window_calling() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.last_request_was(ABANDONED)?;
    server.send(server.anonymous_post("/api/lock")).await?;
    let locked: Result<bool, ApiError> = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(true)));
    Ok(())
}

#[tokio::test]
async fn silent_window_during_the_duplicates_question_skips_them_and_locks_the_vault() -> TestResult
{
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let (_scratch, copy): (ScratchDir, PathBuf) = server.ask_about_a_copy()?;
    server.last_request_was(ABANDONED)?;
    let locked: Result<bool, ApiError> = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(true)));
    assert!(copy.exists());
    Ok(())
}

#[tokio::test]
async fn lock_during_the_duplicates_question_skips_them_and_locks_the_vault() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let (_scratch, copy): (ScratchDir, PathBuf) = server.ask_about_a_copy()?;
    let reply: Reply = server.post("/api/lock", json!({})).await?;
    assert_eq!(reply.status, 204);
    assert!(copy.exists());
    Ok(())
}

#[tokio::test]
async fn silent_window_during_an_import_cancels_it_and_waits_for_it_to_stop() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.state.0.importer.mark_running()?;
    server.last_request_was(ABANDONED)?;
    let locked: Result<bool, ApiError> = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(false)));
    assert!(server.state.0.importer.progress()?.cancelled);
    assert_eq!(server.get("/api/nodes").await?.status, 200);
    Ok(())
}

#[tokio::test]
async fn lock_removes_the_crash_dumps_of_the_page() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let dump: PathBuf = server.crash_dump()?;
    let reply: Reply = server.post("/api/lock", json!({})).await?;
    assert_eq!((reply.status, dump.exists()), (204, false));
    Ok(())
}

#[tokio::test]
async fn silent_window_during_a_check_keeps_the_vault_open() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.state.0.checker.mark_running()?;
    server.last_request_was(ABANDONED)?;
    let locked: Result<bool, ApiError> = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(false)));
    assert_eq!(server.get("/api/nodes").await?.status, 200);
    Ok(())
}

#[tokio::test]
async fn silent_window_during_a_backup_keeps_the_vault_open() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.state.0.backup.mark_running()?;
    server.last_request_was(ABANDONED)?;
    let locked: Result<bool, ApiError> = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(false)));
    assert_eq!(server.get("/api/nodes").await?.status, 200);
    Ok(())
}

#[tokio::test]
async fn silent_window_during_an_export_cancels_it_and_waits_for_it_to_stop() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.state.0.exporter.mark_running()?;
    server.last_request_was(ABANDONED)?;
    let locked: Result<bool, ApiError> = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(false)));
    assert!(server.state.0.exporter.progress()?.cancelled);
    assert_eq!(server.get("/api/nodes").await?.status, 200);
    Ok(())
}

#[tokio::test]
async fn silent_window_with_a_locked_vault_changes_nothing() -> TestResult {
    let server: Server = Server::start(VaultState::Locked).await?;
    server.last_request_was(ABANDONED)?;
    let locked: Result<bool, ApiError> = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(false)));
    Ok(())
}

#[tokio::test]
async fn silent_window_without_a_vault_changes_nothing() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    server.last_request_was(ABANDONED)?;
    let locked: Result<bool, ApiError> = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(false)));
    Ok(())
}

/// The setup's recovery key shows with the vault unlocked; the page's heartbeat keeps it open.
#[tokio::test]
async fn vault_made_by_setup_stays_open_while_the_window_calls() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let location: String = server.default_location.display().to_string();
    server
        .post(
            "/api/setup",
            json!({ "location": location, "password": PASSWORD }),
        )
        .await?;
    server.last_request_was(ABANDONED)?;
    server.get("/api/status").await?;
    let locked: Result<bool, ApiError> = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(false)));
    assert!(server.unlocked().await?);
    Ok(())
}

/// The default 5-minute delay, with no grace.
const IDLE: Duration = Duration::from_mins(5);
const JUST_UNDER_IDLE: Duration = Duration::from_secs(299);

#[tokio::test]
async fn no_input_in_windows_past_the_delay_locks_the_vault() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.time.set_input_idle(Some(IDLE));
    let locked: Result<bool, ApiError> = server.state.lock_if_idle(Instant::now() + IDLE);
    assert!(matches!(locked, Ok(true)));
    assert!(!server.unlocked().await?);
    Ok(())
}

#[tokio::test]
async fn input_in_windows_within_the_delay_or_unknown_keeps_the_vault_open() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.time.set_input_idle(Some(JUST_UNDER_IDLE));
    let recent: Result<bool, ApiError> = server.state.lock_if_idle(Instant::now() + IDLE);
    server.time.set_input_idle(None);
    let unknown: Result<bool, ApiError> = server.state.lock_if_idle(Instant::now() + IDLE);
    assert!(matches!((recent, unknown), (Ok(false), Ok(false))));
    assert!(server.unlocked().await?);
    Ok(())
}

#[tokio::test]
async fn media_the_page_reports_playing_counts_as_input() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.time.set_input_idle(Some(IDLE));
    let reply: Reply = server.post("/api/media", json!({})).await?;
    let locked: Result<bool, ApiError> = server.state.lock_if_idle(Instant::now());
    assert_eq!(reply.status, 204);
    assert!(matches!(locked, Ok(false)));
    Ok(())
}

#[tokio::test]
async fn unattended_reason_names_the_idle_lock() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.time.set_input_idle(Some(IDLE));
    let reason: Option<&str> = server
        .state
        .unattended_reason(Instant::now() + IDLE)
        .map_err(|error| error.0)?;
    assert_eq!(reason, Some("Windows saw no input for the auto-lock delay"));
    Ok(())
}

#[tokio::test]
async fn leaving_the_pc_locks_the_vault_at_once() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let locked: bool = crate::server::lock_on_leave(&server.state, "Windows locked");
    assert!(locked);
    assert!(!server.unlocked().await?);
    Ok(())
}

#[tokio::test]
async fn leaving_during_a_check_locks_the_vault_once_it_ends() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.state.0.checker.mark_running()?;
    let during: bool = crate::server::lock_on_leave(&server.state, "the device is going to sleep");
    let still_running: Option<&str> = server
        .state
        .unattended_reason(Instant::now())
        .map_err(|error| error.0)?;
    server.state.0.checker.release()?;
    let after: Option<&str> = server
        .state
        .unattended_reason(Instant::now())
        .map_err(|error| error.0)?;
    assert_eq!(
        (during, still_running, after),
        (false, None, Some("the user left the device"))
    );
    assert!(!server.unlocked().await?);
    Ok(())
}

#[tokio::test]
async fn leaving_without_a_vault_changes_nothing() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    assert!(!crate::server::lock_on_leave(
        &server.state,
        "Windows locked"
    ));
    Ok(())
}
