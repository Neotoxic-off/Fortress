//! Passwords: what the list hides, what a secret asks for, and the clipboard.

use serde_json::{Value, json};

use super::{Call, Fallible, Reply, Server, VaultState};
use crate::grants::GrantKind;
use fortress_core::testing::TestResult;

const SECRET: &str = "Zebra-Quartz-81-Lamp";

impl Server {
    /// Adds a login and returns its id.
    async fn add_login(&self) -> Fallible<String> {
        let fields: Value = json!({ "fields": {
            "title": "Mail", "username": "me", "password": SECRET, "otp": "JBSWY3DPEHPK3PXP"
        }});
        let reply: Value = self.post("/api/logins", fields).await?.json()?;
        Ok(reply["id"].as_str().ok_or("no id")?.to_owned())
    }
}

#[tokio::test]
async fn the_list_holds_no_secret_and_a_login_is_no_item() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.add_login().await?;
    let reply: Reply = server.get("/api/logins").await?;
    let text: &str = std::str::from_utf8(&reply.body)?;
    assert!(text.contains("Mail"));
    assert!(!text.contains(SECRET) && !text.contains("JBSW"));
    assert_eq!(server.nodes().await?, []);
    Ok(())
}

#[tokio::test]
async fn every_secret_asks_the_user_to_confirm() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let id: String = server.add_login().await?;
    let gets: [String; 3] =
        ["field/password", "past", "code"].map(|what| format!("/api/logins/{id}/{what}"));
    let posts: [String; 3] =
        ["copy/password", "copy/code", "delete"].map(|what| format!("/api/logins/{id}/{what}"));
    for path in &gets {
        assert_eq!(server.get(path).await?.status, 403, "{path}");
    }
    for path in &posts {
        assert_eq!(server.post(path, json!({})).await?.status, 403, "{path}");
    }
    server.confirm().await?;
    let shown: Value = server.get(&gets[0]).await?.json()?;
    let code: Value = server.get(&gets[2]).await?.json()?;
    assert_eq!(shown["value"], SECRET);
    assert_eq!(code["code"].as_str().map(str::len), Some(6));
    assert_eq!(server.post(&posts[2], json!({})).await?.status, 204);
    assert_eq!(server.get("/api/logins").await?.json::<Value>()?, json!([]));
    Ok(())
}

#[tokio::test]
async fn a_lock_takes_the_copied_password_back() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let id: String = server.add_login().await?;
    server.confirm().await?;
    let copy: String = format!("/api/logins/{id}/copy/password");
    let reply: Reply = server.post(&copy, json!({})).await?;
    assert_eq!((reply.status, reply.body.len()), (204, 0));
    assert_eq!(server.clipboard.text()?.as_deref(), Some(SECRET));
    server.post("/api/lock", json!({})).await?;
    assert_eq!(server.clipboard.text()?, None);
    Ok(())
}

#[tokio::test]
async fn the_secret_behind_the_codes_cannot_be_copied() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let id: String = server.add_login().await?;
    server.confirm().await?;
    let reply: Reply = server
        .post(&format!("/api/logins/{id}/copy/otp"), json!({}))
        .await?;
    assert_eq!(reply.status, 400);
    assert_eq!(server.clipboard.text()?, None);
    Ok(())
}

#[tokio::test]
async fn a_password_file_is_read_and_erased_only_once_picked() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let path: std::path::PathBuf = server.scratch.0.join("export.csv");
    std::fs::write(
        &path,
        "name,url,username,password\nMail,https://m.io,me,pw\n",
    )?;
    let body: Value = json!({ "path": path });
    for route in ["/api/logins/import", "/api/logins/import/wipe"] {
        assert_eq!(server.post(route, body.clone()).await?.status, 400);
    }
    server.grants.allow(GrantKind::Logins, [path.clone()])?;
    let early: Reply = server.post("/api/logins/import/wipe", body.clone()).await?;
    assert_eq!((early.status, path.exists()), (400, true));
    let imported: Value = server
        .post("/api/logins/import", body.clone())
        .await?
        .json()?;
    assert_eq!(imported, json!({ "found": 1, "added": 1, "skipped": 0 }));
    assert!(path.exists());
    let wiped: Reply = server.post("/api/logins/import/wipe", body).await?;
    assert_eq!(wiped.status, 204);
    assert!(!path.exists());
    Ok(())
}

#[tokio::test]
async fn passwords_need_the_session_and_stay_out_of_show_only() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let node: fortress_core::index::Node = server.store("a.txt", b"a").await?;
    let anonymous: Call = Call {
        cookie: None,
        ..server.call("GET", "/api/logins")
    };
    assert_eq!(server.send(anonymous).await?.status, 401);
    server
        .post("/api/show", json!({ "ids": [node.id.as_str()] }))
        .await?;
    assert_eq!(server.get("/api/logins").await?.status, 403);
    assert_eq!(server.get("/api/marks").await?.status, 403);
    Ok(())
}
