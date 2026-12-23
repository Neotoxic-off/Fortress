//! Trash, restore and purge.

use serde_json::json;

use super::{Reply, Server, VaultState};
use fortress_core::index::Node;
use fortress_core::testing::TestResult;

#[tokio::test]
async fn trash_restore_purge_and_export_without_a_cookie_are_unauthorized() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let statuses: [u16; 4] = [
        server
            .send(server.anonymous_post("/api/trash"))
            .await?
            .status,
        server
            .send(server.anonymous_post("/api/restore"))
            .await?
            .status,
        server
            .send(server.anonymous_post("/api/purge"))
            .await?
            .status,
        server
            .send(server.anonymous_post("/api/export"))
            .await?
            .status,
    ];
    assert_eq!(statuses, [401, 401, 401, 401]);
    Ok(())
}

#[tokio::test]
async fn trash_keeps_the_item_listed_as_trashed() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let node: Node = server.store("notes.txt", b"later").await?;
    let reply: Reply = server.trash(&node).await?;
    let listed: Vec<Node> = server.nodes().await?;
    assert_eq!(reply.status, 204);
    assert!(listed.iter().all(|item| item.trashed.is_some()));
    assert_eq!(listed.len(), 1);
    Ok(())
}

#[tokio::test]
async fn restore_of_a_trashed_item_puts_it_back() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let node: Node = server.store("notes.txt", b"back").await?;
    server.trash(&node).await?;
    let reply: Reply = server
        .post("/api/restore", json!({ "ids": [node.id.as_str()] }))
        .await?;
    assert_eq!(reply.status, 204);
    assert!(
        server
            .nodes()
            .await?
            .iter()
            .all(|item| item.trashed.is_none())
    );
    Ok(())
}

#[tokio::test]
async fn purge_of_a_trashed_item_deletes_it() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.confirm().await?;
    let node: Node = server.store("notes.txt", b"gone").await?;
    server.trash(&node).await?;
    let reply: Reply = server
        .post("/api/purge", json!({ "ids": [node.id.as_str()] }))
        .await?;
    assert_eq!(reply.status, 204);
    assert_eq!(server.nodes().await?.len(), 0);
    Ok(())
}

#[tokio::test]
async fn purge_of_an_item_not_in_the_trash_is_refused_and_keeps_it() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.confirm().await?;
    let node: Node = server.store("notes.txt", b"stay").await?;
    let reply: Reply = server
        .post("/api/purge", json!({ "ids": [node.id.as_str()] }))
        .await?;
    assert_eq!(reply.status, 404);
    assert_eq!(server.nodes().await?.len(), 1);
    Ok(())
}
