//! Saved preferences and the theme they put on the page.

use serde_json::{Value, json};

use super::{Call, Reply, Server, VaultState};
use fortress_core::config::{Config, ConfigStore, Theme};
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
