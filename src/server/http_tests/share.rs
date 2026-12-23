//! Sealing a share package and opening one.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};
use zeroize::Zeroizing;

use super::{Fallible, Reply, Server, VaultState};
use crate::grants::GrantKind;
use fortress_core::index::Node;
use fortress_core::share;
use fortress_core::testing::TestResult;

#[derive(Deserialize)]
struct SealStarted {
    passphrase: String,
}

/// Seals `notes.txt` into the export folder; returns the package and its passphrase.
async fn sealed(server: &Server) -> Fallible<(PathBuf, String)> {
    let node: Node = server.store("notes.txt", b"shared words").await?;
    let folder: PathBuf = server.export_folder()?;
    server.grants.allow(GrantKind::Export, [folder.clone()])?;
    server.confirm().await?;
    let body: Value =
        json!({ "ids": [node.id.as_str()], "destination": folder.display().to_string() });
    let started: SealStarted = server.post("/api/share", body).await?.json()?;
    server.wait_until_done("/api/share").await?;
    Ok((folder.join("notes.txt.fortress-share"), started.passphrase))
}

async fn open(server: &Server, package: &Path, passphrase: &str) -> Fallible<super::Reply> {
    let body: Value = json!({
        "path": package.display().to_string(),
        "passphrase": passphrase,
        "folder": "Shared – 2026-12-21",
    });
    server.post("/api/share/open", body).await
}

#[tokio::test]
async fn open_of_a_sealed_package_adds_its_items_in_a_new_folder_and_keeps_it() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let (package, passphrase): (PathBuf, String) = sealed(&server).await?;
    server.grants.allow(GrantKind::Package, [package.clone()])?;
    let reply: Reply = open(&server, &package, &passphrase).await?;
    server.wait_until_done("/api/share").await?;
    let mut names: Vec<String> = server
        .nodes()
        .await?
        .into_iter()
        .map(|node| node.name)
        .collect();
    names.sort();
    assert_eq!(reply.status, 200);
    assert_eq!(names, ["Shared – 2026-12-21", "notes.txt", "notes.txt"]);
    assert!(package.exists());
    Ok(())
}

#[tokio::test]
async fn open_with_a_wrong_passphrase_is_refused_and_adds_nothing() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let (package, _): (PathBuf, String) = sealed(&server).await?;
    server.grants.allow(GrantKind::Package, [package.clone()])?;
    let another: Zeroizing<String> = share::new_passphrase()?;
    let reply: Reply = open(&server, &package, &another).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.json::<Value>()?["error"],
        "That passphrase does not open this share package."
    );
    assert_eq!(server.nodes().await?.len(), 1);
    assert!(server.grants.contains(GrantKind::Package, &package)?);
    Ok(())
}

#[tokio::test]
async fn open_of_a_package_never_picked_is_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let (package, passphrase): (PathBuf, String) = sealed(&server).await?;
    let reply: Reply = open(&server, &package, &passphrase).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(server.nodes().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn seal_into_a_folder_never_picked_is_refused_and_writes_nothing() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.confirm().await?;
    let node: Node = server.store("notes.txt", b"words").await?;
    let folder: PathBuf = server.export_folder()?;
    let body: Value =
        json!({ "ids": [node.id.as_str()], "destination": folder.display().to_string() });
    let reply: Reply = server.post("/api/share", body).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(fs::read_dir(&folder)?.count(), 0);
    Ok(())
}

#[tokio::test]
async fn lock_while_a_share_package_is_sealed_is_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.state.0.sharing.mark_running()?;
    let reply: Reply = server.send(server.call("POST", "/api/lock")).await?;
    assert_eq!(
        reply.json::<Value>()?["error"],
        "Wait for the share package to finish first."
    );
    Ok(())
}

#[tokio::test]
async fn seal_into_the_vault_folder_is_refused_and_keeps_the_grant() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.confirm().await?;
    let node: Node = server.store("notes.txt", b"words").await?;
    let inside: PathBuf = server.scratch.0.join("vault");
    server.grants.allow(GrantKind::Export, [inside.clone()])?;
    let body: Value =
        json!({ "ids": [node.id.as_str()], "destination": inside.display().to_string() });
    let reply: Reply = server.post("/api/share", body).await?;
    assert_eq!(reply.status, 400);
    assert!(server.grants.contains(GrantKind::Export, &inside)?);
    assert!(!inside.join("notes.txt.fortress-share").exists());
    Ok(())
}

#[tokio::test]
async fn seal_of_an_unknown_item_is_not_found_and_keeps_the_grant() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.confirm().await?;
    let folder: PathBuf = server.export_folder()?;
    server.grants.allow(GrantKind::Export, [folder.clone()])?;
    let body: Value = json!({
        "ids": ["0123456789abcdef0123456789abcdef"],
        "destination": folder.display().to_string(),
    });
    let reply: Reply = server.post("/api/share", body).await?;
    assert_eq!(reply.status, 404);
    assert!(server.grants.contains(GrantKind::Export, &folder)?);
    Ok(())
}
