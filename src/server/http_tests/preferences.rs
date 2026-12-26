//! Saved preferences and the theme they put on the page.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::{Call, Fallible, Reply, Server, VaultState};
use fortress_core::config::{Config, ConfigStore, Preferences, Protection, Theme};
use fortress_core::testing::{PASSWORD, TestResult};

#[tokio::test]
async fn preferences_before_any_vault_are_the_defaults() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let reply: Reply = server.get("/api/preferences").await?;
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.json::<Value>()?,
        json!({
            "theme": "graphite",
            "viewMode": "grid",
            "contentProtection": true,
            "sort": { "key": "name", "direction": "ascending" },
            "autoLockMinutes": 5,
            "checkUpdates": true,
            "animatedBackground": true,
            "look": {
                "scene": "theme",
                "accent": "theme",
                "shape": "theme",
                "icons": "theme",
                "folders": "theme",
                "typeface": "theme",
                "density": "theme"
            },
            "importExplained": false
        })
    );
    Ok(())
}

#[tokio::test]
async fn preferences_put_are_saved_served_and_applied_to_the_window() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let wanted: Value = json!({
        "theme": "midnight",
        "viewMode": "list",
        "contentProtection": false,
        "sort": { "key": "size", "direction": "descending" },
        "autoLockMinutes": 15,
        "checkUpdates": true,
        "animatedBackground": true,
        "look": {
            "scene": "rain",
            "accent": "teal",
            "shape": "round",
            "icons": "thin",
            "folders": "outline",
            "typeface": "serif",
            "density": "compact"
        },
        "importExplained": true
    });
    let reply: Reply = server.put("/api/preferences", wanted.clone()).await?;
    let saved: Config = ConfigStore::new(server.scratch.0.join("config.json"))
        .load()?
        .ok_or("no config")?;
    assert_eq!(reply.status, 200);
    assert_eq!(
        server.get("/api/preferences").await?.json::<Value>()?,
        wanted
    );
    assert_eq!(saved.preferences.theme, Theme::Midnight);
    assert_eq!(server.protections()?, [false]);
    Ok(())
}

#[tokio::test]
async fn preferences_with_an_unknown_value_are_refused_and_change_nothing() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let bad: Value = json!({
        "theme": "neon",
        "viewMode": "grid",
        "contentProtection": true,
        "sort": { "key": "name", "direction": "ascending" },
        "autoLockMinutes": 5,
        "checkUpdates": true,
        "animatedBackground": true
    });
    let reply: Reply = server.put("/api/preferences", bad).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        server.get("/api/preferences").await?.json::<Value>()?["theme"],
        "graphite"
    );
    assert_eq!(server.protections()?, Vec::<bool>::new());
    Ok(())
}

#[tokio::test]
async fn preferences_with_a_missing_field_are_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let reply: Reply = server
        .put("/api/preferences", json!({ "theme": "rose" }))
        .await?;
    assert_eq!(reply.status, 400);
    Ok(())
}

#[tokio::test]
async fn preferences_without_a_cookie_are_unauthorized() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let read: Reply = server
        .send(Call {
            cookie: None,
            ..server.call("GET", "/api/preferences")
        })
        .await?;
    let write: Reply = server
        .send(Call {
            cookie: None,
            json: Some(json!({
                "theme": "rose",
                "viewMode": "grid",
                "contentProtection": false,
                "sort": { "key": "name", "direction": "ascending" },
                "autoLockMinutes": 5,
                "checkUpdates": true,
                "animatedBackground": true
            })),
            ..server.call("PUT", "/api/preferences")
        })
        .await?;
    assert_eq!(read.status, 401);
    assert_eq!(write.status, 401);
    assert_eq!(server.protections()?, Vec::<bool>::new());
    Ok(())
}

#[tokio::test]
async fn index_page_carries_the_saved_theme() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let before: String = String::from_utf8(server.get("/").await?.body)?;
    let wanted: Value = json!({
        "theme": "sage",
        "viewMode": "grid",
        "contentProtection": true,
        "sort": { "key": "name", "direction": "ascending" },
        "autoLockMinutes": 5,
        "checkUpdates": true,
        "animatedBackground": true
    });
    server.put("/api/preferences", wanted).await?;
    let after: String = String::from_utf8(server.get("/").await?.body)?;
    assert!(before.contains("<html lang=\"en\" data-theme=\"graphite\" "));
    assert!(after.contains("<html lang=\"en\" data-theme=\"sage\" "));
    Ok(())
}

#[tokio::test]
async fn setup_keeps_the_saved_preferences() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let wanted: Value = json!({
        "theme": "rose",
        "viewMode": "list",
        "contentProtection": true,
        "sort": { "key": "name", "direction": "ascending" },
        "autoLockMinutes": 5,
        "checkUpdates": true,
        "animatedBackground": true
    });
    server.put("/api/preferences", wanted).await?;
    server
        .post(
            "/api/setup",
            json!({
                "location": server.default_location.display().to_string(),
                "password": PASSWORD,
            }),
        )
        .await?;
    let saved: Config = ConfigStore::new(server.scratch.0.join("config.json"))
        .load()?
        .ok_or("no config")?;
    assert_eq!(saved.preferences.theme, Theme::Rose);
    assert!(saved.vault_path.is_some());
    Ok(())
}

/// Preferences with weak protection and the rose theme.
fn weak() -> Value {
    json!({
        "theme": "rose",
        "viewMode": "grid",
        "contentProtection": false,
        "sort": { "key": "name", "direction": "ascending" },
        "autoLockMinutes": 30,
        "checkUpdates": false,
        "animatedBackground": true
    })
}

impl Server {
    fn config(&self) -> ConfigStore {
        ConfigStore::new(self.scratch.0.join("config.json"))
    }

    /// Writes `preferences` into `config.json`, as anyone running as the user could.
    fn edit_config(&self, preferences: Value) -> Fallible<()> {
        let preferences: Preferences = serde_json::from_value(preferences)?;
        self.config()
            .update(|config| config.preferences = preferences)?;
        Ok(())
    }

    async fn served_protection(&self) -> Fallible<Protection> {
        let served: Preferences = self.get("/api/preferences").await?.json()?;
        Ok(served.protection())
    }

    async fn relock(&self) -> Fallible<()> {
        self.post("/api/lock", json!({})).await?;
        let reply: Reply = self
            .post("/api/unlock", json!({ "password": PASSWORD }))
            .await?;
        if reply.status != 204 {
            return Err(format!("unlock answered {}", reply.status).into());
        }
        Ok(())
    }
}

#[tokio::test]
async fn unlock_of_a_vault_without_settings_ignores_config_and_uses_the_defaults() -> TestResult {
    let server: Server = Server::start(VaultState::Locked).await?;
    server.edit_config(weak())?;
    server
        .post("/api/unlock", json!({ "password": PASSWORD }))
        .await?;
    assert_eq!(
        server.served_protection().await?,
        Preferences::default().protection()
    );
    assert_eq!(server.protections()?, [true]);
    Ok(())
}

#[tokio::test]
async fn deleting_the_settings_and_editing_config_weakens_nothing() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let mut stronger: Value = weak();
    stronger["contentProtection"] = json!(true);
    stronger["autoLockMinutes"] = json!(1);
    stronger["checkUpdates"] = json!(true);
    server.put("/api/preferences", stronger).await?;
    std::fs::remove_file(server.scratch.0.join("vault").join("settings.bin"))?;
    server.edit_config(weak())?;
    server.post("/api/lock", json!({})).await?;
    // Deleting the settings once saved makes the vault older than this PC saw: open it anyway.
    let refused: Reply = server
        .post("/api/unlock", json!({ "password": PASSWORD }))
        .await?;
    server
        .post(
            "/api/unlock",
            json!({ "password": PASSWORD, "openOlder": true }),
        )
        .await?;
    assert_eq!(
        (refused.status, server.served_protection().await?),
        (409, Preferences::default().protection())
    );
    Ok(())
}

#[tokio::test]
async fn setup_keeps_the_protection_chosen_before_the_vault_existed() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    server.put("/api/preferences", weak()).await?;
    server
        .post(
            "/api/setup",
            json!({
                "location": server.default_location.display().to_string(),
                "password": PASSWORD,
            }),
        )
        .await?;
    server.edit_config(json!(Preferences::default()))?;
    server.relock().await?;
    let chosen: Protection = serde_json::from_value::<Preferences>(weak())?.protection();
    assert_eq!(server.served_protection().await?, chosen);
    Ok(())
}

#[tokio::test]
async fn protection_changed_while_unlocked_lives_in_the_vault_only() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let mut stronger: Value = weak();
    stronger["contentProtection"] = json!(true);
    stronger["autoLockMinutes"] = json!(1);
    stronger["checkUpdates"] = json!(true);
    let reply: Reply = server.put("/api/preferences", stronger.clone()).await?;
    let config: Config = server.config().load()?.ok_or("no config")?;
    server.relock().await?;
    let expected: Protection = serde_json::from_value::<Preferences>(stronger)?.protection();
    assert_eq!(reply.status, 200);
    assert_eq!(server.served_protection().await?, expected);
    assert_eq!(
        config.preferences.protection(),
        Preferences::default().protection()
    );
    assert_eq!(config.preferences.theme, Theme::Rose);
    Ok(())
}

#[tokio::test]
async fn a_weaker_protection_asks_who_you_are_even_with_the_header_moved_away() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let header: PathBuf = server.scratch.0.join("vault").join("vault.json");
    std::fs::rename(&header, header.with_extension("away"))?;
    server.put("/api/preferences", weak()).await?;
    assert_eq!(
        server.served_protection().await?,
        Preferences::default().protection()
    );
    Ok(())
}

#[tokio::test]
async fn protection_cannot_change_while_the_vault_is_locked_but_the_rest_can() -> TestResult {
    let server: Server = Server::start(VaultState::Locked).await?;
    let mut stronger: Value = weak();
    stronger["contentProtection"] = json!(true);
    stronger["autoLockMinutes"] = json!(1);
    stronger["checkUpdates"] = json!(true);
    let mut themed: Value = json!(Preferences::default());
    themed["theme"] = json!("rose");
    let refused: Reply = server.put("/api/preferences", stronger).await?;
    let saved: Reply = server.put("/api/preferences", themed).await?;
    let config: Config = server.config().load()?.ok_or("no config")?;
    assert_eq!((refused.status, saved.status), (423, 200));
    assert_eq!(config.preferences.theme, Theme::Rose);
    assert_eq!(
        server.served_protection().await?,
        Preferences::default().protection()
    );
    Ok(())
}
