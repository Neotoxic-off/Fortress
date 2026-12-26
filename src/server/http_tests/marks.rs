//! Stars, tags and folder colors.

use serde_json::{Value, json};

use super::{Reply, Server, VaultState};
use fortress_core::index::Node;
use fortress_core::testing::TestResult;

#[tokio::test]
async fn marks_are_listed_by_item_and_never_as_an_item() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let node: Node = server.store("notes.txt", b"text").await?;
    let id: &str = node.id.as_str();
    for change in [
        json!({ "kind": "star", "on": true }),
        json!({ "kind": "tag", "name": "Work", "on": true }),
        json!({ "kind": "color", "color": "teal" }),
    ] {
        let body: Value = json!({ "ids": [id], "change": change });
        assert_eq!(server.post("/api/marks", body).await?.status, 204);
    }
    let marks: Value = server.get("/api/marks").await?.json()?;
    let expected: Value = json!({ id: { "starred": true, "tags": ["Work"], "color": "teal" } });
    assert_eq!(marks, expected);
    assert_eq!(server.nodes().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn marks_need_the_session_and_an_unlocked_vault() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let anonymous: Reply = server.send(server.anonymous_post("/api/marks")).await?;
    server.post("/api/lock", json!({})).await?;
    let locked: Reply = server.get("/api/marks").await?;
    assert_eq!(anonymous.status, 401);
    assert_ne!(locked.status, 200);
    Ok(())
}
