//! Confirming it is the user before letting files out, deleting for good or weakening protection.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{Value, json};

use super::{Call, Fallible, Reply, Server, VaultState};
use crate::grants::GrantKind;
use fortress_core::index::Node;
use fortress_core::testing::{PASSWORD, TestResult};

const GRACE: Duration = Duration::from_mins(1);
const JUST_UNDER_GRACE: Duration = Duration::from_secs(59);

/// Preferences with capture protection off, auto-lock and update checks as by default.
fn without_capture_protection() -> Value {
    json!({ "theme": "graphite", "viewMode": "grid", "contentProtection": false, "sort": { "key": "name", "direction": "ascending" }, "autoLockMinutes": 5, "checkUpdates": true, "animatedBackground": true })
}

impl Server {
    async fn fresh(&self) -> Fallible<bool> {
        self.get("/api/reauth").await?.json::<Value>()?["fresh"]
            .as_bool()
            .ok_or_else(|| "no fresh flag".into())
    }

    /// The status and code of a request the server answers before it is confirmed.
    async fn refusal(
        &self,
        method: &'static str,
        path: &str,
        json: Value,
    ) -> Fallible<(u16, Value)> {
        let call: Call = Call {
            json: Some(json),
            ..self.call(method, path)
        };
        let reply: Reply = self.send(call).await?;
        Ok((reply.status, reply.json::<Value>()?["code"].clone()))
    }
}

#[tokio::test]
async fn reauth_status_tells_whether_hello_is_offered_and_nothing_holds_yet() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.hello.available.store(true, Ordering::SeqCst);
    let status: Value = server.get("/api/reauth").await?.json()?;
    assert_eq!(status, json!({ "hello": true, "fresh": false }));
    Ok(())
}

#[tokio::test]
async fn reauth_with_the_password_holds_for_a_minute() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.confirm().await?;
    let just_after: bool = server.fresh().await?;
    server.time.advance(JUST_UNDER_GRACE);
    let before_the_end: bool = server.fresh().await?;
    server.time.advance(Duration::from_secs(1));
    assert_eq!(
        (just_after, before_the_end, server.fresh().await?),
        (true, true, false)
    );
    Ok(())
}

#[tokio::test]
async fn reauth_with_a_wrong_password_is_unauthorized_and_grants_nothing() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let reply: Reply = server
        .post("/api/reauth", json!({ "password": "not the password" }))
        .await?;
    assert_eq!((reply.status, server.fresh().await?), (401, false));
    Ok(())
}

#[tokio::test]
async fn reauth_with_the_password_while_locked_is_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Locked).await?;
    let reply: Reply = server
        .post("/api/reauth", json!({ "password": PASSWORD }))
        .await?;
    assert_eq!((reply.status, server.fresh().await?), (423, false));
    Ok(())
}

#[tokio::test]
async fn reauth_with_hello_holds_once_windows_verified_the_user() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.hello.verifies.store(true, Ordering::SeqCst);
    let reply: Reply = server.post("/api/reauth", json!({ "hello": true })).await?;
    assert_eq!((reply.status, server.fresh().await?), (204, true));
    Ok(())
}

/// The page only asks for Windows Hello: its word that the user passed counts for nothing.
#[tokio::test]
async fn reauth_with_hello_that_windows_did_not_verify_grants_nothing() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let reply: Reply = server.post("/api/reauth", json!({ "hello": true })).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.json::<Value>()?["error"],
        "Windows Hello did not confirm it is you."
    );
    assert!(!server.fresh().await?);
    Ok(())
}

#[tokio::test]
async fn reauth_with_both_ways_none_or_an_unknown_field_is_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.hello.verifies.store(true, Ordering::SeqCst);
    let both: Value = json!({ "password": PASSWORD, "hello": true });
    let statuses: [u16; 4] = [
        server.post("/api/reauth", both).await?.status,
        server.post("/api/reauth", json!({})).await?.status,
        server
            .post("/api/reauth", json!({ "hello": false }))
            .await?
            .status,
        server
            .post("/api/reauth", json!({ "verified": true }))
            .await?
            .status,
    ];
    assert_eq!(statuses, [400, 400, 400, 422]);
    assert!(!server.fresh().await?);
    Ok(())
}

#[tokio::test]
async fn lock_ends_the_confirmation() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.confirm().await?;
    server.post("/api/lock", json!({})).await?;
    server
        .post("/api/unlock", json!({ "password": PASSWORD }))
        .await?;
    assert!(!server.fresh().await?);
    Ok(())
}

#[tokio::test]
async fn actions_that_let_files_or_text_out_or_delete_them_need_a_confirmation() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let node: Node = server.store("notes.txt", b"words").await?;
    let folder: PathBuf = server.export_folder()?;
    server.grants.allow(GrantKind::Export, [folder.clone()])?;
    let items: Value = json!({ "ids": [node.id.as_str()], "destination": folder.display().to_string(), "cleanPhotos": true });
    let download: String = format!("/api/files/{}?download=true", node.id.as_str());
    let refusals: [(u16, Value); 5] = [
        server.refusal("POST", "/api/export", items.clone()).await?,
        server.refusal("POST", "/api/share", items).await?,
        server
            .refusal("POST", "/api/purge", json!({ "ids": [node.id.as_str()] }))
            .await?,
        server.refusal("GET", &download, json!({})).await?,
        server.refusal("POST", "/api/clipboard", json!({})).await?,
    ];
    assert_eq!(refusals.to_vec(), vec![(403, json!("reauth")); 5]);
    assert_eq!(std::fs::read_dir(&folder)?.count(), 0);
    assert!(server.grants.contains(GrantKind::Export, &folder)?);
    Ok(())
}

#[tokio::test]
async fn copying_text_is_allowed_within_a_confirmation_only() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.confirm().await?;
    let during: Reply = server.post("/api/clipboard", json!({})).await?;
    server.time.advance(GRACE);
    let after: Reply = server.post("/api/clipboard", json!({})).await?;
    assert_eq!((during.status, after.status), (204, 403));
    Ok(())
}
/// Neither using a confirmation nor asking about it makes it last longer than a minute.
#[tokio::test]
async fn using_or_asking_about_a_confirmation_never_extends_it() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.confirm().await?;
    server.time.advance(JUST_UNDER_GRACE);
    let used: Reply = server.post("/api/clipboard", json!({})).await?;
    server.fresh().await?;
    server.time.advance(Duration::from_secs(1));
    let after: Reply = server.post("/api/clipboard", json!({})).await?;
    assert_eq!((used.status, after.status), (204, 403));
    Ok(())
}

/// A confirmation given before a lock, replayed after the next unlock, holds nothing.
#[tokio::test]
async fn confirmation_given_before_a_lock_is_gone_after_the_next_unlock() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.confirm().await?;
    server.post("/api/lock", json!({})).await?;
    server
        .post("/api/unlock", json!({ "password": PASSWORD }))
        .await?;
    let replayed: Reply = server.post("/api/clipboard", json!({})).await?;
    assert_eq!(replayed.status, 403);
    Ok(())
}

#[tokio::test]
async fn download_after_a_confirmation_and_viewing_without_one_are_served() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let node: Node = server.store("notes.txt", b"words").await?;
    let viewed: Reply = server
        .get(&format!("/api/files/{}", node.id.as_str()))
        .await?;
    server.confirm().await?;
    let downloaded: Reply = server
        .get(&format!("/api/files/{}?download=true", node.id.as_str()))
        .await?;
    assert_eq!((viewed.status, downloaded.status), (200, 200));
    assert_eq!(downloaded.body, b"words");
    Ok(())
}

#[tokio::test]
async fn native_downloads_are_allowed_only_within_a_confirmation() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let before: bool = server.state.may_download();
    server.confirm().await?;
    let during: bool = server.state.may_download();
    server.time.advance(GRACE);
    assert_eq!(
        (before, during, server.state.may_download()),
        (false, true, false)
    );
    Ok(())
}

#[tokio::test]
async fn weaker_preferences_need_a_confirmation_once_a_vault_exists() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let (status, code): (u16, Value) = server
        .refusal("PUT", "/api/preferences", without_capture_protection())
        .await?;
    let kept: Value = server.get("/api/preferences").await?.json()?;
    assert_eq!((status, code), (403, json!("reauth")));
    assert_eq!(kept["contentProtection"], true);
    // The unlock put the vault's protection in force: capture hidden.
    assert_eq!(server.protections()?, vec![true]);
    server.confirm().await?;
    let saved: Reply = server
        .put("/api/preferences", without_capture_protection())
        .await?;
    assert_eq!(
        (saved.status, server.protections()?),
        (200, vec![true, false])
    );
    Ok(())
}

#[tokio::test]
async fn weaker_preferences_include_a_longer_auto_lock_and_update_checks_off() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let mut longer: Value = without_capture_protection();
    longer["contentProtection"] = json!(true);
    let mut unchecked: Value = longer.clone();
    longer["autoLockMinutes"] = json!(30);
    unchecked["checkUpdates"] = json!(false);
    let statuses: [u16; 2] = [
        server.put("/api/preferences", longer).await?.status,
        server.put("/api/preferences", unchecked).await?.status,
    ];
    assert_eq!(statuses, [403, 403]);
    Ok(())
}

#[tokio::test]
async fn stronger_or_equal_preferences_need_no_confirmation() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let mut preferences: Value = without_capture_protection();
    preferences["contentProtection"] = json!(true);
    preferences["autoLockMinutes"] = json!(1);
    preferences["theme"] = json!("rose");
    let reply: Reply = server.put("/api/preferences", preferences).await?;
    assert_eq!(reply.status, 200);
    Ok(())
}
