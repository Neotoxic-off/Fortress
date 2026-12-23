//! Re-key Vault and what it refuses while it runs.

use std::path::PathBuf;
use std::sync::{Arc, LockResult, MutexGuard, mpsc};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::task::JoinError;

use super::{Call, Fallible, Reply, Server, VaultState};
use crate::grants::GrantKind;
use crate::server::AppState;
use fortress_core::index::Node;
use fortress_core::testing::{PASSWORD, TestResult};
use fortress_core::vault::Vault;

/// Long enough for a request that does not wait to have acted.
const WHILE: Duration = Duration::from_millis(150);
const BUSY: &str = "Wait for the re-key to finish first.";

impl Server {
    async fn rekey(&self) -> Fallible<Reply> {
        let reply: Reply = self
            .post("/api/rekey", json!({ "password": PASSWORD }))
            .await?;
        self.wait_until_done("/api/rekey").await?;
        Ok(reply)
    }

    async fn take_recovery_key(&self) -> Fallible<Value> {
        let reply: Value = self
            .post("/api/rekey/recovery-key", json!({}))
            .await?
            .json()?;
        Ok(reply["recoveryKey"].clone())
    }

    async fn key_unconfirmed(&self) -> Fallible<Value> {
        let status: Value = self.get("/api/status").await?.json()?;
        Ok(status["recoveryKeyUnconfirmed"].clone())
    }
}

#[tokio::test]
async fn rekey_answers_no_key_and_every_file_reads_back_after_it() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let node: Node = server.store("notes.txt", b"kept through a re-key").await?;
    let reply: Reply = server.rekey().await?;
    let progress: Value = server.get("/api/rekey").await?.json()?;
    let read: Reply = server
        .get(&format!("/api/files/{}", node.id.as_str()))
        .await?;
    let status: Value = server.get("/api/status").await?.json()?;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.json::<Value>()?["recoveryKey"], Value::Null);
    assert_eq!(progress["failures"], json!([]));
    assert_eq!(read.body, b"kept through a re-key");
    assert_eq!(status["rekeyPending"], false);
    Ok(())
}

#[tokio::test]
async fn new_recovery_key_is_handed_once_after_the_rekey_and_stays_unconfirmed_until_saved()
-> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let before: Value = server.key_unconfirmed().await?;
    server.rekey().await?;
    let finished: Value = server.key_unconfirmed().await?;
    let first: Value = server.take_recovery_key().await?;
    let second: Value = server.take_recovery_key().await?;
    let confirm: Reply = server.post("/api/recovery-key/confirm", json!({})).await?;
    let confirmed: Value = server.key_unconfirmed().await?;
    assert_eq!([before, finished, confirmed], [false, true, false]);
    assert!(first.is_string());
    assert_eq!(second, Value::Null);
    assert_eq!(confirm.status, 204);
    Ok(())
}

#[tokio::test]
async fn new_recovery_key_not_taken_before_a_lock_is_gone_but_stays_unconfirmed() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.rekey().await?;
    server.send(server.call("POST", "/api/lock")).await?;
    server
        .post("/api/unlock", json!({ "password": PASSWORD }))
        .await?;
    assert_eq!(server.take_recovery_key().await?, Value::Null);
    assert_eq!(server.key_unconfirmed().await?, true);
    Ok(())
}

#[tokio::test]
async fn rekey_while_another_job_runs_is_refused_and_changes_nothing() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.state.0.checker.mark_running()?;
    let reply: Reply = server
        .post("/api/rekey", json!({ "password": PASSWORD }))
        .await?;
    let status: Value = server.get("/api/status").await?.json()?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.json::<Value>()?["error"],
        "Wait for the check to finish first."
    );
    assert!(!server.state.0.rekey.is_running()?);
    assert_eq!(status["rekeyPending"], false);
    Ok(())
}

#[tokio::test]
async fn rekey_with_a_wrong_password_frees_the_jobs_it_held_back() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server
        .post(
            "/api/rekey",
            json!({ "password": "not the password at all" }),
        )
        .await?;
    let check: Reply = server.post("/api/check", json!({})).await?;
    assert_eq!(check.status, 200);
    Ok(())
}

#[tokio::test]
async fn rekey_with_a_wrong_password_is_unauthorized() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let reply: Reply = server
        .post(
            "/api/rekey",
            json!({ "password": "not the password at all" }),
        )
        .await?;
    assert_eq!(reply.status, 401);
    Ok(())
}

#[tokio::test]
async fn lock_during_a_rekey_is_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.state.0.rekey.mark_running()?;
    let reply: Reply = server.send(server.call("POST", "/api/lock")).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(reply.json::<Value>()?["error"], BUSY);
    Ok(())
}

#[tokio::test]
async fn jobs_and_deleting_for_good_during_a_rekey_are_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.confirm().await?;
    let node: Node = server.store("notes.txt", b"stays").await?;
    let original: PathBuf = server.original("more.txt", b"later")?;
    server.state.0.rekey.mark_running()?;
    let replies: [Reply; 4] = [
        server.import(&original).await?,
        server.post("/api/check", json!({})).await?,
        server
            .post("/api/purge", json!({ "ids": [node.id.as_str()] }))
            .await?,
        server
            .post("/api/recovery-key", json!({ "password": PASSWORD }))
            .await?,
    ];
    let errors: Vec<Value> = replies
        .iter()
        .map(|reply| reply.json::<Value>().map(|body| body["error"].clone()))
        .collect::<Result<_, _>>()?;
    assert_eq!(errors, [BUSY; 4]);
    assert!(original.exists());
    Ok(())
}

/// Keeps the lock every job starts under until told to let go.
struct HeldJobStart {
    release: mpsc::Sender<()>,
    holder: thread::JoinHandle<()>,
}

impl HeldJobStart {
    fn new(state: &AppState) -> Fallible<Self> {
        let state: AppState = state.clone();
        let (ready, is_ready): (mpsc::Sender<bool>, mpsc::Receiver<bool>) = mpsc::channel();
        let (release, released): (mpsc::Sender<()>, mpsc::Receiver<()>) = mpsc::channel();
        let holder: thread::JoinHandle<()> = thread::spawn(move || {
            let held: LockResult<MutexGuard<'_, ()>> = state.0.job_start.lock();
            if ready.send(held.is_ok()).is_ok() {
                released.recv().unwrap_or_default();
            }
        });
        if !is_ready.recv()? {
            return Err("the job start lock is poisoned".into());
        }
        Ok(Self { release, holder })
    }

    fn release(self) -> Fallible<()> {
        self.release.send(())?;
        self.holder.join().map_err(|_| "the holder panicked".into())
    }
}

/// The status of `request` sent while a job starts, and whether `acted` held before it ended.
async fn sent_while_a_job_starts(
    server: &Server,
    request: Call,
    acted: impl FnOnce(&Vault) -> bool + Send + 'static,
) -> Fallible<(u16, bool)> {
    let vault: Arc<Vault> = server.state.vault().map_err(|error| error.0)?;
    let held: HeldJobStart = HeldJobStart::new(&server.state)?;
    let watch: tokio::task::JoinHandle<Result<bool, String>> =
        tokio::task::spawn_blocking(move || {
            thread::sleep(WHILE);
            let early: bool = acted(&vault);
            held.release().map_err(|error| error.to_string())?;
            Ok::<bool, String>(early)
        });
    let (reply, early): (Fallible<Reply>, Result<Result<bool, String>, JoinError>) =
        tokio::join!(server.send(request), watch);
    Ok((reply?.status, early??))
}

#[tokio::test]
async fn lock_waits_for_a_job_that_starts() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let outcome: (u16, bool) =
        sent_while_a_job_starts(&server, server.call("POST", "/api/lock"), |vault| {
            !vault.is_unlocked().unwrap_or(true)
        })
        .await?;
    assert_eq!(outcome, (204, false));
    Ok(())
}

#[tokio::test]
async fn deleting_for_good_waits_for_a_rekey_that_starts() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.confirm().await?;
    let node: Node = server.store("notes.txt", b"goes").await?;
    let ids: Value = json!({ "ids": [node.id.as_str()] });
    server.post("/api/trash", ids.clone()).await?;
    let request: Call = Call {
        json: Some(ids),
        ..server.call("POST", "/api/purge")
    };
    let outcome: (u16, bool) = sent_while_a_job_starts(&server, request, |vault| {
        vault.nodes().is_ok_and(|nodes| nodes.is_empty())
    })
    .await?;
    assert_eq!(outcome, (204, false));
    Ok(())
}

#[tokio::test]
async fn opening_another_vault_waits_for_a_job_that_starts() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let same: PathBuf = server.scratch.0.join("vault");
    server.grants.allow(GrantKind::Location, [same.clone()])?;
    let request: Call = Call {
        json: Some(json!({ "path": same.display().to_string() })),
        ..server.call("POST", "/api/open")
    };
    let outcome: (u16, bool) = sent_while_a_job_starts(&server, request, |vault| {
        !vault.is_unlocked().unwrap_or(true)
    })
    .await?;
    assert_eq!(outcome, (200, false));
    Ok(())
}
