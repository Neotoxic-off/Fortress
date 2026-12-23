//! Upgrade Vault: the prerelease conversion to format 2.

use serde_json::{Value, json};

use super::{Reply, Server, VaultState};
use fortress_core::index::Node;
use fortress_core::testing::TestResult;

const NOT_IN_LOG_FORMAT: &str = "This is not available in this vault format yet.";

async fn offering(vault: VaultState) -> Result<Server, Box<dyn std::error::Error>> {
    Server::start_with(vault, false, true).await
}

#[tokio::test]
async fn upgrade_keeps_the_vault_open_and_its_files_and_the_status_says_format_2() -> TestResult {
    let server: Server = offering(VaultState::Unlocked).await?;
    let node: Node = server
        .store("notes.txt", b"kept through the upgrade")
        .await?;
    let before: Value = server.get("/api/status").await?.json()?;
    let reply: Reply = server.post("/api/upgrade", json!({})).await?;
    let after: Value = server.get("/api/status").await?.json()?;
    let read: Reply = server
        .get(&format!("/api/files/{}", node.id.as_str()))
        .await?;
    let backup: Reply = server.back_up(&server.backup_drive()?).await?;
    assert_eq!(reply.status, 204);
    assert_eq!(
        (&before["format2Preview"], &before["logFormat"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(
        (&after["unlocked"], &after["logFormat"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(read.body, b"kept through the upgrade");
    assert_eq!(backup.status, 400);
    assert_eq!(backup.json::<Value>()?["error"], NOT_IN_LOG_FORMAT);
    Ok(())
}

#[tokio::test]
async fn upgrade_of_a_locked_vault_is_refused_as_locked() -> TestResult {
    let server: Server = offering(VaultState::Locked).await?;
    let reply: Reply = server.post("/api/upgrade", json!({})).await?;
    assert_eq!(reply.status, 423);
    Ok(())
}

#[tokio::test]
async fn upgrade_of_a_vault_already_of_format_2_is_refused() -> TestResult {
    let server: Server = offering(VaultState::Unlocked).await?;
    server.post("/api/upgrade", json!({})).await?;
    let reply: Reply = server.post("/api/upgrade", json!({})).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.json::<Value>()?["error"],
        "This vault is already upgraded."
    );
    Ok(())
}

#[tokio::test]
async fn upgrade_without_the_prerelease_opt_in_is_refused_and_changes_nothing() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let reply: Reply = server.post("/api/upgrade", json!({})).await?;
    let status: Value = server.get("/api/status").await?.json()?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        (&status["format2Preview"], &status["logFormat"]),
        (&json!(false), &json!(false))
    );
    Ok(())
}

#[tokio::test]
async fn upgrade_without_the_session_cookie_is_unauthorized() -> TestResult {
    let server: Server = offering(VaultState::Unlocked).await?;
    let reply: Reply = server
        .send(super::Call {
            cookie: None,
            ..server.call("POST", "/api/upgrade")
        })
        .await?;
    let status: Value = server.get("/api/status").await?.json()?;
    assert_eq!(reply.status, 401);
    assert_eq!(status["logFormat"], false);
    Ok(())
}
