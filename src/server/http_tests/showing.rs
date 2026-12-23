//! Show Only These: what the window may still reach, and that only a lock ends it.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Call, Fallible, PASSWORD, Reply, Server, VaultState};
use fortress_core::index::Node;
use fortress_core::testing::TestResult;

impl Server {
    async fn show_only(&self, nodes: &[&Node]) -> Fallible<u16> {
        let ids: Vec<&str> = nodes.iter().map(|node| node.id.as_str()).collect();
        Ok(self.post("/api/show", json!({ "ids": ids })).await?.status)
    }

    /// The statuses the page gets for these requests, in order.
    async fn answers(&self, calls: &[(&'static str, String)]) -> Fallible<Vec<u16>> {
        let mut statuses: Vec<u16> = Vec::new();
        for (method, path) in calls {
            let call: Call = Call {
                json: (*method != "GET").then(|| json!({})),
                ..self.call(method, path)
            };
            statuses.push(self.send(call).await?.status);
        }
        Ok(statuses)
    }
}

#[tokio::test]
async fn show_only_lists_the_chosen_files_in_order_without_their_names() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let first: Node = server.store("Lisbon.jpg", b"one").await?;
    server.store("private.txt", b"two").await?;
    let last: Node = server.store("Porto.md", b"three").await?;
    let status: u16 = server.show_only(&[&last, &first]).await?;
    let nodes: Vec<Node> = server.nodes().await?;
    let reply: Value = server.get("/api/status").await?.json()?;
    let listed: Vec<_> = nodes.iter().map(|node| (&node.id, &*node.name)).collect();
    assert_eq!(status, 204);
    assert_eq!(listed, [(&last.id, "Item 1.md"), (&first.id, "Item 2.jpg")]);
    assert_eq!(
        (&reply["showing"], &reply["holdsFiles"]),
        (&json!(true), &json!(false))
    );
    Ok(())
}

#[tokio::test]
async fn show_only_serves_the_chosen_file_and_refuses_the_rest() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let shown: Node = server.store("Lisbon.jpg", b"one").await?;
    let hidden: Node = server.store("private.txt", b"two").await?;
    server.show_only(&[&shown]).await?;
    let (shown, hidden): (&str, &str) = (shown.id.as_str(), hidden.id.as_str());
    let allowed: Vec<u16> = server
        .answers(&[
            ("GET", "/".to_owned()),
            ("GET", "/js/main.js".to_owned()),
            ("GET", "/api/preferences".to_owned()),
            ("GET", format!("/api/files/{shown}")),
        ])
        .await?;
    let refused: Vec<u16> = server
        .answers(&[
            ("GET", format!("/api/files/{hidden}")),
            ("GET", format!("/api/thumbs/{hidden}")),
            ("GET", format!("/api/files/{shown}?download=true")),
            ("GET", format!("/api/files/{shown}?%64ownload=true")),
            ("GET", "/api/handoff".to_owned()),
            ("POST", "/api/show".to_owned()),
            ("POST", "/api/unlock".to_owned()),
            ("POST", "/api/pick".to_owned()),
            ("POST", "/api/export".to_owned()),
            ("POST", "/api/purge".to_owned()),
            ("POST", "/api/clipboard".to_owned()),
            ("POST", format!("/api/nodes/{shown}/rename")),
            ("PUT", "/api/preferences".to_owned()),
            ("DELETE", format!("/api/files/{shown}")),
        ])
        .await?;
    assert_eq!(allowed, [200; 4]);
    assert_eq!(refused, [403; 14]);
    Ok(())
}

#[tokio::test]
async fn show_only_forbids_saving_until_the_vault_locks() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let shown: Node = server.store("Lisbon.pdf", b"%PDF").await?;
    let before: bool = server.state.may_save();
    server.show_only(&[&shown]).await?;
    let during: bool = server.state.may_save();
    server.post("/api/lock", json!({})).await?;
    assert_eq!(
        (before, during, server.state.may_save()),
        (true, false, true)
    );
    Ok(())
}

#[tokio::test]
async fn show_only_refuses_a_job_whose_request_came_just_before() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let shown: Node = server.store("Lisbon.jpg", b"one").await?;
    server.show_only(&[&shown]).await?;
    assert!(server.state.start_job(|| Ok(())).is_err());
    Ok(())
}

#[tokio::test]
async fn show_only_ends_with_a_lock_and_the_password() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let shown: Node = server.store("Lisbon.jpg", b"one").await?;
    server.store("private.txt", b"two").await?;
    server.show_only(&[&shown]).await?;
    let locked: Reply = server.post("/api/lock", json!({})).await?;
    let while_locked: Reply = server.get("/api/nodes").await?;
    server
        .post("/api/unlock", json!({ "password": PASSWORD }))
        .await?;
    assert_eq!((locked.status, while_locked.status), (204, 423));
    assert_eq!(server.nodes().await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn show_only_ends_when_an_abandoned_vault_locks() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let shown: Node = server.store("Lisbon.jpg", b"one").await?;
    server.show_only(&[&shown]).await?;
    let later: Instant = Instant::now() + Duration::from_hours(1);
    let locked: bool = server
        .state
        .lock_if_abandoned(later)
        .map_err(|error| error.0)?;
    let unlocked: Reply = server
        .post("/api/unlock", json!({ "password": PASSWORD }))
        .await?;
    assert!(locked);
    assert_eq!(unlocked.status, 204);
    Ok(())
}

#[tokio::test]
async fn show_only_of_nothing_a_folder_or_a_locked_vault_is_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let folder: Node = server
        .post("/api/folders", json!({ "parent": null, "name": "Trips" }))
        .await?
        .json()?;
    let statuses: [u16; 2] = [
        server.show_only(&[]).await?,
        server.show_only(&[&folder]).await?,
    ];
    let still_open: usize = server.nodes().await?.len();
    server.post("/api/lock", json!({})).await?;
    let while_locked: u16 = server.show_only(&[&folder]).await?;
    assert_eq!(statuses, [400, 404]);
    assert_eq!((still_open, while_locked), (1, 423));
    Ok(())
}

#[tokio::test]
async fn show_only_during_a_backup_is_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let shown: Node = server.store("Lisbon.jpg", b"one").await?;
    server.state.0.backup.mark_running()?;
    assert_eq!(server.show_only(&[&shown]).await?, 400);
    Ok(())
}
