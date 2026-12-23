//! Removing Windows Recent shortcuts to originals an import erased.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};

use super::{Server, VaultState};
use crate::recent::tests::shortcut_bytes;
use fortress_core::testing::{FAST_KDF, TestResult};
use fortress_core::vault::Vault;

#[tokio::test]
async fn opening_another_vault_forgets_what_imports_took() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let original: PathBuf = server.original("photo.jpg", b"pixels")?;
    server
        .state
        .imported_sources()
        .map_err(|error| error.0)?
        .push(original);
    let other: Arc<Vault> = Arc::new(Vault::new(server.scratch.0.join("Other"), FAST_KDF));
    server.state.replace_vault(other).map_err(|error| error.0)?;
    let forgotten: bool = server
        .state
        .imported_sources()
        .map_err(|error| error.0)?
        .is_empty();
    assert!(forgotten);
    Ok(())
}

#[tokio::test]
async fn shortcuts_to_imported_originals_are_counted_then_removed_once() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let recent: PathBuf = server.scratch.0.join("Recent");
    fs::create_dir_all(&recent)?;
    let imported: PathBuf = server.original("photo.jpg", b"pixels")?;
    let shortcut: PathBuf = recent.join("photo.jpg.lnk");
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
