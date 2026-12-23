//! Checking for a newer Fortress, then installing it in place of the program.

use std::fs;
use std::path::PathBuf;

use serde_json::{Value, json};

use super::{
    Call, MAX_POLLS, NEWER_RELEASE, POLL_INTERVAL, PROGRAM, RUNNING_PROGRAM, Reply, Server,
    VaultState,
};
use crate::update::tests::EXECUTABLE;
use fortress_core::testing::TestResult;

impl Server {
    /// Polls the update status until it leaves `passing`, and returns it.
    async fn update_status_after(&self, passing: &str) -> super::Fallible<Value> {
        for _ in 0..MAX_POLLS {
            let status: Value = self.get("/api/update").await?.json()?;
            if status["state"] != passing {
                return Ok(status);
            }
            tokio::task::spawn_blocking(|| std::thread::sleep(POLL_INTERVAL)).await?;
        }
        Err(format!("the update stayed {passing}").into())
    }
}

#[tokio::test]
async fn update_status_before_any_check_is_idle() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let reply: Reply = server.get("/api/update").await?;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.json::<Value>()?, json!({ "state": "idle" }));
    Ok(())
}

#[tokio::test]
async fn update_check_offers_the_newer_release_with_its_notes() -> TestResult {
    let server: Server = Server::start(VaultState::Locked).await?;
    let reply: Reply = server.post("/api/update/check", json!({})).await?;
    assert_eq!(reply.status, 200);
    let status: Value = server.update_status_after("checking").await?;
    let version: &str = NEWER_RELEASE.trim_start_matches('v');
    assert_eq!(
        status,
        json!({ "state": "available", "version": version, "notes": "- Faster import" })
    );
    Ok(())
}

#[tokio::test]
async fn update_install_replaces_the_program_and_keeps_the_old_one() -> TestResult {
    let server: Server = Server::start(VaultState::Locked).await?;
    server.post("/api/update/check", json!({})).await?;
    server.update_status_after("checking").await?;
    let reply: Reply = server.post("/api/update/install", json!({})).await?;
    assert_eq!(reply.status, 200);
    let status: Value = server.update_status_after("installing").await?;
    assert_eq!(status["state"], "installed");
    let program: PathBuf = server.scratch.0.join(PROGRAM);
    assert_eq!(fs::read(&program)?, EXECUTABLE);
    assert_eq!(
        fs::read(program.with_extension("exe.old"))?,
        RUNNING_PROGRAM
    );
    Ok(())
}

#[tokio::test]
async fn update_install_without_an_offer_is_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Locked).await?;
    let reply: Reply = server.post("/api/update/install", json!({})).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(fs::read(server.scratch.0.join(PROGRAM))?, RUNNING_PROGRAM);
    Ok(())
}

#[tokio::test]
async fn update_routes_without_the_session_cookie_are_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Locked).await?;
    let mut statuses: Vec<u16> = Vec::new();
    for (method, path) in [
        ("GET", "/api/update"),
        ("POST", "/api/update/check"),
        ("POST", "/api/update/install"),
    ] {
        let call: Call = Call {
            cookie: None,
            ..server.call(method, path)
        };
        statuses.push(server.send(call).await?.status);
    }
    assert_eq!(statuses, [401, 401, 401]);
    Ok(())
}
