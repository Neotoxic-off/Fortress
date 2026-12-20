//! Removing Windows Recent shortcuts to originals an import erased.

use std::fs;

use serde_json::{Value, json};

use super::{Server, VaultState};
use crate::recent::tests::shortcut_bytes;
use crate::vault::tests::TestResult;

#[tokio::test]
async fn shortcuts_to_imported_originals_are_counted_then_removed_once() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let recent = server.scratch.0.join("Recent");
    fs::create_dir_all(&recent)?;
    let imported = server.original("photo.jpg", b"pixels")?;
    let shortcut = recent.join("photo.jpg.lnk");
    fs::write(
        &shortcut,
        shortcut_bytes(&imported.to_string_lossy(), true)?,
    )?;
    let unknown: Value = server.get("/api/recent-shortcuts").await?.json()?;
    server.store("photo.jpg", b"pixels").await?;
    let counted: Value = server.get("/api/recent-shortcuts").await?.json()?;
    let removed: Value = server
        .post("/api/recent-shortcuts", json!({}))
        .await?
        .json()?;
    let again: Value = server.get("/api/recent-shortcuts").await?.json()?;
    assert_eq!(
        [
            &unknown["count"],
            &counted["count"],
            &removed["count"],
            &again["count"]
        ],
        [0, 1, 1, 0]
    );
    assert!(!shortcut.exists());
    Ok(())
}
