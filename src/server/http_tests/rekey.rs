//! Re-key Vault and what it refuses while it runs.

use serde_json::{Value, json};

use super::{Server, VaultState};
use crate::vault::tests::{PASSWORD, TestResult};

const BUSY: &str = "Wait for the re-key to finish first.";

#[tokio::test]
async fn rekey_answers_a_recovery_key_and_every_file_reads_back_after_it() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let node = server.store("notes.txt", b"kept through a re-key").await?;
    let reply = server
        .post("/api/rekey", json!({ "password": PASSWORD }))
        .await?;
    server.wait_until_done("/api/rekey").await?;
    let progress: Value = server.get("/api/rekey").await?.json()?;
    let read = server
        .get(&format!("/api/files/{}", node.id.as_str()))
        .await?;
    let status: Value = server.get("/api/status").await?.json()?;
    assert_eq!(reply.status, 200);
    assert!(reply.json::<Value>()?["recoveryKey"].is_string());
    assert_eq!(progress["failures"], json!([]));
    assert_eq!(read.body, b"kept through a re-key");
    assert_eq!(status["rekeyPending"], false);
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
    ];
    let errors: Vec<Value> = replies
        .iter()
        .map(|reply| reply.json::<Value>().map(|body| body["error"].clone()))
        .collect::<Result<_, _>>()?;
    assert_eq!(errors, [BUSY, BUSY, BUSY]);
    assert!(original.exists());
    Ok(())
}
