//! Re-key Vault and what it refuses while it runs.

use serde_json::{Value, json};

use super::{Fallible, Reply, Server, VaultState};
use crate::vault::tests::{PASSWORD, TestResult};

const BUSY: &str = "Wait for the re-key to finish first.";

impl Server {
    async fn rekey(&self) -> Fallible<Reply> {
        let reply = self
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
    let server = Server::start(VaultState::Unlocked).await?;
    let node = server.store("notes.txt", b"kept through a re-key").await?;
    let reply = server.rekey().await?;
    let progress: Value = server.get("/api/rekey").await?.json()?;
    let read = server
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
    let server = Server::start(VaultState::Unlocked).await?;
    let before = server.key_unconfirmed().await?;
    server.rekey().await?;
    let finished = server.key_unconfirmed().await?;
    let first = server.take_recovery_key().await?;
    let second = server.take_recovery_key().await?;
    let confirm = server.post("/api/recovery-key/confirm", json!({})).await?;
    let confirmed = server.key_unconfirmed().await?;
    assert_eq!([before, finished, confirmed], [false, true, false]);
    assert!(first.is_string());
    assert_eq!(second, Value::Null);
    assert_eq!(confirm.status, 204);
    Ok(())
}

#[tokio::test]
async fn new_recovery_key_not_taken_before_a_lock_is_gone_but_stays_unconfirmed() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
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
    let server = Server::start(VaultState::Unlocked).await?;
    server.state.0.checker.mark_running()?;
    let reply = server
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
    let server = Server::start(VaultState::Unlocked).await?;
    server
        .post(
            "/api/rekey",
            json!({ "password": "not the password at all" }),
        )
        .await?;
    let check = server.post("/api/check", json!({})).await?;
    assert_eq!(check.status, 200);
    Ok(())
}

#[tokio::test]
async fn rekey_with_a_wrong_password_is_unauthorized() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let reply = server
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
    let server = Server::start(VaultState::Unlocked).await?;
    server.state.0.rekey.mark_running()?;
    let reply = server.send(server.call("POST", "/api/lock")).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(reply.json::<Value>()?["error"], BUSY);
    Ok(())
}

#[tokio::test]
async fn jobs_and_deleting_for_good_during_a_rekey_are_refused() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let node = server.store("notes.txt", b"stays").await?;
    let original = server.original("more.txt", b"later")?;
    server.state.0.rekey.mark_running()?;
    let replies = [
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
