//! Setup, status, password changes and the recovery key.

use std::fs::{self, File};
use std::ops::Range;
use std::path::PathBuf;

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Fallible, ONE_DRIVE, Platform, Reply, Server, VaultState};
use crate::grants::GrantKind;
use fortress_core::config::{Preferences, vault_root};
use fortress_core::testing::{FAST_KDF, PASSWORD, TestResult};
#[cfg(windows)]
use fortress_core::testing::{SHARE_READ, hold_open};
use fortress_core::vault::Vault;

#[tokio::test]
async fn setup_in_a_location_never_picked_is_rejected_and_creates_nothing() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let location: PathBuf = server.scratch.0.join("elsewhere");
    let reply: Reply = server
        .post(
            "/api/setup",
            json!({ "location": location.display().to_string(), "password": PASSWORD }),
        )
        .await?;
    assert_eq!(reply.status, 400);
    assert!(!location.exists());
    Ok(())
}

/// The new vault moves into the server before its session starts, so the key stays where it was
/// kept in RAM: each lock releases exactly the region its unlock kept.
#[tokio::test]
async fn setup_and_unlock_keep_the_key_where_the_lock_releases_it() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let location: String = server.default_location.display().to_string();
    server
        .post(
            "/api/setup",
            json!({ "location": location, "password": PASSWORD }),
        )
        .await?;
    server.post("/api/lock", json!({})).await?;
    server
        .post("/api/unlock", json!({ "password": PASSWORD }))
        .await?;
    server.post("/api/lock", json!({})).await?;
    let calls: Vec<(&str, Range<usize>)> = server.key_memory.calls()?;
    let names: Vec<&str> = calls.iter().map(|(call, _)| *call).collect();
    assert_eq!(names, ["keep", "release", "keep", "release"]);
    assert!(calls.iter().all(|(_, region)| *region == calls[0].1));
    Ok(())
}
#[tokio::test]
async fn setup_in_the_default_location_creates_the_vault_there() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let reply: Reply = server
        .post(
            "/api/setup",
            json!({
                "location": server.default_location.display().to_string(),
                "password": PASSWORD,
            }),
        )
        .await?;
    assert_eq!(reply.status, 200);
    assert!(Vault::exists_at(&vault_root(&server.default_location)));
    Ok(())
}

const NEW_PASSWORD: &str = "a brand new and longer passphrase";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecoveryKeyReply {
    recovery_key: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatusReply {
    has_recovery_key: bool,
}

impl Server {
    async fn unlock_status(&self, password: &str) -> Fallible<u16> {
        let reply: Reply = self
            .post("/api/unlock", json!({ "password": password }))
            .await?;
        Ok(reply.status)
    }

    pub(super) async fn lock(&self) -> Fallible<()> {
        let reply: Reply = self.post("/api/lock", json!({})).await?;
        if reply.status != 204 {
            return Err(format!("lock answered {}", reply.status).into());
        }
        Ok(())
    }

    async fn recover(&self, recovery_key: &str) -> Fallible<Reply> {
        let body: Value = json!({ "recoveryKey": recovery_key, "password": NEW_PASSWORD });
        self.post("/api/recover", body).await
    }

    /// `vault.json.bak`, as the replies name it.
    fn header_copy(&self) -> PathBuf {
        self.scratch.0.join("vault").join("vault.json.bak")
    }
}

#[tokio::test]
async fn import_of_a_path_granted_before_a_lock_is_refused_after_unlock() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let path: PathBuf = server.original("dropped.txt", b"1")?;
    server.grants.allow(GrantKind::Import, [path.clone()])?;
    server.lock().await?;
    let unlock: u16 = server.unlock_status(PASSWORD).await?;
    let reply: Reply = server.import(&path).await?;
    assert_eq!((unlock, reply.status), (204, 400));
    assert!(path.exists());
    Ok(())
}

#[tokio::test]
async fn change_password_lets_only_the_new_password_unlock() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let body: Value = json!({ "current": PASSWORD, "password": NEW_PASSWORD });
    let reply: Reply = server.post("/api/password", body).await?;
    server.lock().await?;
    let unlocks: [u16; 2] = [
        server.unlock_status(PASSWORD).await?,
        server.unlock_status(NEW_PASSWORD).await?,
    ];
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.json::<Value>()?.get("staleBackup"),
        Some(&Value::Null)
    );
    assert_eq!(unlocks, [401, 204]);
    Ok(())
}

#[tokio::test]
async fn change_password_with_a_wrong_current_password_is_unauthorized() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let body: Value =
        json!({ "current": "not the right password at all", "password": NEW_PASSWORD });
    let reply: Reply = server.post("/api/password", body).await?;
    assert_eq!(reply.status, 401);
    Ok(())
}

#[tokio::test]
async fn change_password_while_locked_is_refused_with_locked() -> TestResult {
    let server: Server = Server::start(VaultState::Locked).await?;
    let body: Value = json!({ "current": PASSWORD, "password": NEW_PASSWORD });
    let reply: Reply = server.post("/api/password", body).await?;
    assert_eq!(reply.status, 423);
    Ok(())
}

#[tokio::test]
async fn password_and_recovery_routes_without_a_cookie_are_unauthorized() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let statuses: [u16; 3] = [
        server
            .send(server.anonymous_post("/api/password"))
            .await?
            .status,
        server
            .send(server.anonymous_post("/api/recovery-key"))
            .await?
            .status,
        server
            .send(server.anonymous_post("/api/recover"))
            .await?
            .status,
    ];
    assert_eq!(statuses, [401, 401, 401]);
    Ok(())
}

#[tokio::test]
async fn setup_answers_a_recovery_key_that_is_never_cached() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let location: String = server.default_location.display().to_string();
    let reply: Reply = server
        .post(
            "/api/setup",
            json!({ "location": location, "password": PASSWORD }),
        )
        .await?;
    let key: RecoveryKeyReply = reply.json()?;
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    assert_eq!(key.recovery_key.split('-').count(), 13);
    Ok(())
}

#[tokio::test]
async fn new_recovery_key_is_never_cached_and_resets_the_password() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let reply: Reply = server
        .post("/api/recovery-key", json!({ "password": PASSWORD }))
        .await?;
    let key: RecoveryKeyReply = reply.json()?;
    let status: StatusReply = server.get("/api/status").await?.json()?;
    server.lock().await?;
    let recovered: Reply = server.recover(&key.recovery_key).await?;
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    assert_eq!(
        reply.json::<Value>()?.get("staleBackup"),
        Some(&Value::Null)
    );
    assert!(status.has_recovery_key);
    assert_eq!(recovered.status, 204);
    assert_eq!(server.unlock_status(NEW_PASSWORD).await?, 204);
    Ok(())
}

#[tokio::test]
async fn recovery_key_test_tells_the_right_key_from_another() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let key: RecoveryKeyReply = server
        .post("/api/recovery-key", json!({ "password": PASSWORD }))
        .await?
        .json()?;
    let mut statuses: Vec<u16> = Vec::new();
    for tried in [key.recovery_key, ["0000"; 13].join("-"), "short".to_owned()] {
        let body: Value = json!({ "recoveryKey": tried });
        statuses.push(server.post("/api/recovery-key/test", body).await?.status);
    }
    assert_eq!(statuses, [204, 401, 400]);
    Ok(())
}

#[tokio::test]
async fn new_recovery_key_while_locked_is_refused_with_locked() -> TestResult {
    let server: Server = Server::start(VaultState::Locked).await?;
    let reply: Reply = server
        .post("/api/recovery-key", json!({ "password": PASSWORD }))
        .await?;
    assert_eq!(reply.status, 423);
    Ok(())
}

#[tokio::test]
async fn new_recovery_key_with_a_wrong_password_is_unauthorized() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let reply: Reply = server
        .post(
            "/api/recovery-key",
            json!({ "password": "not the right password at all" }),
        )
        .await?;
    assert_eq!(reply.status, 401);
    Ok(())
}

#[tokio::test]
async fn recover_with_another_key_is_unauthorized_and_keeps_the_password() -> TestResult {
    let server: Server = Server::start(VaultState::Locked).await?;
    let other_key: String = ["0000"; 13].join("-");
    let reply: Reply = server.recover(&other_key).await?;
    assert_eq!(reply.status, 401);
    assert_eq!(server.unlock_status(PASSWORD).await?, 204);
    Ok(())
}

#[tokio::test]
async fn recover_with_a_garbled_key_is_a_bad_request() -> TestResult {
    let server: Server = Server::start(VaultState::Locked).await?;
    let reply: Reply = server.recover("not-a-key").await?;
    assert_eq!(reply.status, 400);
    Ok(())
}

#[tokio::test]
async fn status_names_a_stale_header_copy_only_while_unlocked() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let copy: PathBuf = server.header_copy();
    fs::write(&copy, b"{\"stale\": true}")?;
    let unlocked: Value = server.get("/api/status").await?.json()?;
    server.lock().await?;
    let locked: Value = server.get("/api/status").await?.json()?;
    assert_eq!(unlocked["staleBackup"], json!(copy.display().to_string()));
    assert_eq!(locked.get("staleBackup"), Some(&Value::Null));
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn change_password_names_a_header_copy_it_could_not_update() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let copy: PathBuf = server.header_copy();
    let _other_program: File = hold_open(&copy, SHARE_READ)?;
    let body: Value = json!({ "current": PASSWORD, "password": NEW_PASSWORD });
    let reply: Reply = server.post("/api/password", body).await?;
    assert_eq!(reply.status, 200);
    let stale: Value = reply.json::<Value>()?["staleBackup"].clone();
    assert_eq!(stale, json!(copy.display().to_string()));
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn new_recovery_key_names_a_header_copy_it_could_not_update() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let copy: PathBuf = server.header_copy();
    let _other_program: File = hold_open(&copy, SHARE_READ)?;
    let reply: Reply = server
        .post("/api/recovery-key", json!({ "password": PASSWORD }))
        .await?;
    assert_eq!(reply.status, 200);
    let stale: Value = reply.json::<Value>()?["staleBackup"].clone();
    assert_eq!(stale, json!(copy.display().to_string()));
    Ok(())
}

#[tokio::test]
async fn recover_while_another_window_has_the_vault_open_is_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Locked).await?;
    let other_window: Vault = Vault::new(server.scratch.0.join("vault"), FAST_KDF);
    other_window.unlock(PASSWORD)?;
    let reply: Reply = server.recover(&["0000"; 13].join("-")).await?;
    let body: Value = reply.json()?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        body["error"],
        json!("This vault is open in another Fortress window.")
    );
    Ok(())
}

#[tokio::test]
async fn status_lists_the_onedrive_folders() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let status: Value = server.get("/api/status").await?.json()?;
    assert_eq!(status["oneDriveFolders"], json!([ONE_DRIVE]));
    Ok(())
}

#[tokio::test]
async fn unlock_of_a_vault_from_a_newer_fortress_is_a_conflict_that_asks_for_an_update()
-> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.lock().await?;
    let header: PathBuf = server.scratch.0.join("vault").join("vault.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&header)?)?;
    saved["version"] = json!(5);
    fs::write(&header, serde_json::to_vec(&saved)?)?;
    let reply: Reply = server
        .post("/api/unlock", json!({ "password": PASSWORD }))
        .await?;
    assert_eq!(reply.status, 409);
    assert_eq!(
        reply.json::<Value>()?["error"],
        json!("A newer version of Fortress has upgraded this vault. Update Fortress to open it.")
    );
    Ok(())
}

#[tokio::test]
async fn unlock_of_an_older_copy_is_a_conflict_until_the_user_opens_it_knowingly() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.lock().await?;
    let header: PathBuf = server.scratch.0.join("vault").join("vault.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&header)?)?;
    saved["generation"]["value"] = json!(0);
    fs::write(&header, serde_json::to_vec(&saved)?)?;
    let refused: Reply = server
        .post("/api/unlock", json!({ "password": PASSWORD }))
        .await?;
    let opened: Reply = server
        .post(
            "/api/unlock",
            json!({ "password": PASSWORD, "openOlder": true }),
        )
        .await?;
    server.lock().await?;
    assert_eq!(
        (refused.status, refused.json::<Value>()?["code"].clone()),
        (409, json!("olderCopy"))
    );
    assert_eq!(opened.status, 204);
    assert_eq!(server.unlock_status(PASSWORD).await?, 204);
    Ok(())
}

#[tokio::test]
async fn another_vault_starts_with_the_default_protection() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let mut relaxed: Value = server.get("/api/preferences").await?.json()?;
    relaxed["contentProtection"] = json!(false);
    relaxed["autoLockMinutes"] = json!(30);
    server.confirm().await?;
    let changed: Reply = server.put("/api/preferences", relaxed).await?;
    server.post("/api/lock", json!({})).await?;
    let location: String = server.default_location.display().to_string();
    let made: Reply = server
        .post(
            "/api/setup",
            json!({ "location": location, "password": PASSWORD }),
        )
        .await?;
    let shown: Value = server.get("/api/preferences").await?.json()?;
    let default: Value = serde_json::to_value(Preferences::default())?;
    assert!(changed.status < 300 && made.status == 200);
    for key in ["contentProtection", "autoLockMinutes", "checkUpdates"] {
        assert_eq!(shown[key], default[key], "{key}");
    }
    Ok(())
}

#[tokio::test]
async fn page_lays_itself_out_for_a_phone_on_android_only() -> TestResult {
    let mut marks: Vec<bool> = Vec::new();
    for platform in [Platform::Windows, Platform::Android] {
        let server: Server = Server::start_with(VaultState::Missing, false, platform).await?;
        let page: String = String::from_utf8(server.get("/").await?.body)?;
        marks.push(page.contains("<html data-platform=\"android\" "));
    }
    assert_eq!(marks, [false, true]);
    Ok(())
}

#[tokio::test]
async fn android_never_replaces_its_own_program() -> TestResult {
    let server: Server = Server::start_with(VaultState::Unlocked, false, Platform::Android).await?;
    let reply: Reply = server.post("/api/update/install", json!({})).await?;
    assert_eq!(reply.status, 400);
    assert!(String::from_utf8(reply.body)?.contains("On Android"));
    Ok(())
}

#[tokio::test]
async fn vault_is_open_only_while_unlocked() -> TestResult {
    let locked: Server = Server::start(VaultState::Locked).await?;
    let unlocked: Server = Server::start(VaultState::Unlocked).await?;
    assert_eq!(
        [locked.state.is_open(), unlocked.state.is_open()],
        [false, true]
    );
    Ok(())
}
