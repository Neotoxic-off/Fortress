//! Adding a device to the vault, joining one, and the sync between the two, over loopback.

use std::fs;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Fallible, Reply, Server, VaultState};
use crate::grants::GrantKind;
use crate::server::syncing::Alone;
use fortress_core::index::Node;
use fortress_core::testing::{PASSWORD, TestResult};

pub(super) const POLLS: u32 = 150;

/// The PC that created the vault, upgraded, holding `notes.txt`.
async fn creator() -> Fallible<(Server, Node)> {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let node: Node = server.store("notes.txt", b"some notes").await?;
    server.post("/api/upgrade", json!({})).await?;
    Ok((server, node))
}

/// Polls `path` until `done` holds for its answer.
pub(super) async fn wait_for(
    server: &Server,
    path: &str,
    done: impl Fn(&Value) -> bool,
) -> Fallible<Value> {
    let mut last: Value = Value::Null;
    for _ in 0..POLLS {
        last = server.get(path).await?.json()?;
        if done(&last) {
            return Ok(last);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(format!("{path} stayed at {last}").into())
}

async fn code_of(server: &Server) -> Fallible<String> {
    server.confirm().await?;
    let reply: Value = server
        .post("/api/devices/invite", json!({}))
        .await?
        .json()?;
    Ok(reply["code"].as_str().ok_or("no code")?.to_owned())
}

/// A PC without a vault that used `code`, and the number it shows.
async fn guest_of(code: &str) -> Fallible<(Server, Value)> {
    let guest: Server = Server::start(VaultState::Missing).await?;
    let location: String = guest.default_location.display().to_string();
    let reply: Reply = guest
        .post("/api/join", json!({ "code": code, "location": location }))
        .await?;
    let started: Value = reply.json()?;
    Ok((guest, started["number"].clone()))
}

/// Says on the PC that joins that the other one shows it, once the vault arrived.
async fn confirm_join(guest: &Server) -> Fallible<Value> {
    wait_for(guest, "/api/join", |join| join["state"] == "arrived").await?;
    guest.post("/api/join/confirm", json!({})).await?.json()
}

/// Both PCs once the second one joined and opened the vault.
async fn joined() -> Fallible<(Server, Server, Node)> {
    let (host, node): (Server, Node) = creator().await?;
    let (guest, number): (Server, Value) = guest_of(&code_of(&host).await?).await?;
    host.post("/api/devices/answer", json!({ "number": number }))
        .await?;
    confirm_join(&guest).await?;
    let unlocked: Reply = guest
        .post("/api/unlock", json!({ "password": PASSWORD }))
        .await?;
    if unlocked.status != 204 {
        return Err(format!("unlock answered {}", unlocked.status).into());
    }
    Ok((host, guest, node))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pc_that_joins_opens_the_vault_with_its_password_and_receives_its_files() -> TestResult {
    let (host, node): (Server, Node) = creator().await?;
    let (guest, number): (Server, Value) = guest_of(&code_of(&host).await?).await?;
    let asked: Value = host.get("/api/sync").await?.json()?;
    let waiting: Value = guest.get("/api/join").await?.json()?;
    host.post("/api/devices/answer", json!({ "number": number }))
        .await?;
    confirm_join(&guest).await?;
    wait_for(&host, "/api/sync", |sync| {
        sync["pairing"]["state"] == "added"
    })
    .await?;
    let shown: Value = guest.get("/api/status").await?.json()?;
    guest
        .post("/api/unlock", json!({ "password": PASSWORD }))
        .await?;
    wait_for(&guest, "/api/sync", |sync| {
        sync["lastSyncs"]
            .as_array()
            .is_some_and(|all| all.len() == 1)
    })
    .await?;
    let read: Reply = guest
        .get(&format!("/api/files/{}", node.id.as_str()))
        .await?;
    let listed: Value = host.get("/api/devices").await?.json()?;
    assert_eq!(asked["pairing"]["state"], "asking");
    assert_eq!(asked["pairing"]["number"], Value::Null);
    assert_eq!(waiting["state"], "waiting");
    assert_eq!(
        (&shown["initialized"], &shown["unlocked"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(read.body, b"some notes");
    assert_eq!(listed["canManage"], true);
    assert_eq!(listed["devices"].as_array().map(Vec::len), Some(2));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_reaches_the_other_pc_and_a_removed_pc_gets_no_more() -> TestResult {
    let (host, guest, _): (Server, Server, Node) = joined().await?;
    let folders = |name: &'static str| {
        move |nodes: &Value| {
            nodes
                .as_array()
                .is_some_and(|nodes| nodes.iter().any(|node| node["name"] == name))
        }
    };
    guest
        .post("/api/folders", json!({ "parent": null, "name": "Mine" }))
        .await?;
    wait_for(&host, "/api/nodes", folders("Mine")).await?;
    let listed: Value = host.get("/api/devices").await?.json()?;
    let other: Value = listed["devices"]
        .as_array()
        .and_then(|all| all.iter().find(|device| device["isThisOne"] == false))
        .ok_or("no other device")?["id"]
        .clone();
    host.time.advance(Duration::from_mins(2));
    let unconfirmed: Reply = host
        .post("/api/devices/remove", json!({ "id": other }))
        .await?;
    host.confirm().await?;
    let removed: Reply = host
        .post("/api/devices/remove", json!({ "id": other }))
        .await?;
    let alone: Value = host.get("/api/sync").await?.json()?;
    host.post("/api/folders", json!({ "parent": null, "name": "Later" }))
        .await?;
    guest.post("/api/sync", json!({})).await?;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let nodes: Value = guest.get("/api/nodes").await?.json()?;
    assert_eq!((unconfirmed.status, removed.status), (403, 204));
    assert_eq!(alone["on"], false);
    assert!(!folders("Later")(&nodes));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pc_that_joined_renames_the_creator_which_sees_it() -> TestResult {
    let (host, guest, _): (Server, Server, Node) = joined().await?;
    let listed: Value = host.get("/api/devices").await?.json()?;
    let id: Value = listed["devices"]
        .as_array()
        .and_then(|all| all.iter().find(|device| device["isThisOne"] == true))
        .ok_or("the creator is not listed")?["id"]
        .clone();
    let rename = |name: &str| json!({ "id": id, "name": name });
    // The guest learns that it was added at its first sync.
    wait_for(&guest, "/api/sync", |sync| {
        sync["lastSyncs"]
            .as_array()
            .is_some_and(|all| !all.is_empty())
    })
    .await?;
    let renamed: Reply = guest.post("/api/devices/name", rename("Desk")).await?;
    let refused: Reply = guest.post("/api/devices/name", rename("")).await?;
    wait_for(&host, "/api/devices", |list| {
        list["devices"]
            .as_array()
            .is_some_and(|all| all.iter().any(|device| device["name"] == "Desk"))
    })
    .await?;
    assert_eq!((renamed.status, refused.status), (204, 400));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_vault_goes_on_the_network_only_to_sync_and_a_lock_takes_it_off() -> TestResult {
    let (host, _): (Server, Node) = creator().await?;
    let single: Value = host.get("/api/sync").await?.json()?;
    let refused: Reply = host.post("/api/devices/invite", json!({})).await?;
    let first: String = code_of(&host).await?;
    let inviting: Value = host.get("/api/sync").await?.json()?;
    host.post("/api/devices/cancel", json!({})).await?;
    let cancelled: Value = host.get("/api/sync").await?.json()?;
    code_of(&host).await?;
    host.lock().await?;
    let locked: Value = host.get("/api/sync").await?.json()?;
    let late: Server = Server::start(VaultState::Missing).await?;
    let location: String = late.default_location.display().to_string();
    let unknown: Reply = late
        .post(
            "/api/join",
            json!({ "code": "fortress1-00", "location": location }),
        )
        .await?;
    assert_eq!(single["on"], false);
    assert_eq!(refused.status, 403);
    assert!(first.starts_with("fortress1-"));
    assert_eq!(
        (&inviting["on"], &inviting["pairing"]["state"]),
        (&json!(true), &json!("waiting"))
    );
    assert_eq!(
        (&cancelled["on"], &locked["on"]),
        (&json!(false), &json!(false))
    );
    assert_eq!(unknown.status, 400);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pc_that_gives_up_or_is_declined_keeps_nothing() -> TestResult {
    let (host, _): (Server, Node) = creator().await?;
    let (gone, _): (Server, Value) = guest_of(&code_of(&host).await?).await?;
    gone.post("/api/join/cancel", json!({})).await?;
    let left: Value = wait_for(&host, "/api/sync", |sync| {
        sync["pairing"]["state"] == "failed"
    })
    .await?;
    let (guest, _): (Server, Value) = guest_of(&code_of(&host).await?).await?;
    host.post("/api/devices/answer", json!({ "number": null }))
        .await?;
    let ended: Value = wait_for(&guest, "/api/join", |join| join["state"] == "failed").await?;
    assert!(left["pairing"]["reason"].is_string());
    assert!(ended["reason"].is_string());
    assert!(!guest.default_location.join("Fortress Vault").exists());
    assert!(!gone.default_location.join("Fortress Vault").exists());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_join_cancelled_before_the_answer_changes_nothing_later() -> TestResult {
    let (host, _): (Server, Node) = creator().await?;
    let (guest, _): (Server, Value) = guest_of(&code_of(&host).await?).await?;
    let cancelled: Value = guest.post("/api/join/cancel", json!({})).await?.json()?;
    let after: Value = guest.get("/api/join").await?.json()?;
    wait_for(&host, "/api/sync", |sync| {
        sync["pairing"]["state"] == "failed"
    })
    .await?;
    let shown: Value = guest.get("/api/status").await?.json()?;
    assert_eq!(
        (&cancelled["state"], &after["state"]),
        (&json!("idle"), &json!("idle"))
    );
    assert_eq!(shown["initialized"], false);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_code_replaces_the_join_that_waits() -> TestResult {
    let (host, _): (Server, Node) = creator().await?;
    let (guest, _): (Server, Value) = guest_of(&code_of(&host).await?).await?;
    let code: String = code_of(&host).await?;
    let location: String = guest.default_location.display().to_string();
    let second: Value = guest
        .post("/api/join", json!({ "code": code, "location": location }))
        .await?
        .json()?;
    host.post("/api/devices/answer", json!({ "number": second["number"] }))
        .await?;
    confirm_join(&guest).await?;
    let listed: Value = host.get("/api/devices").await?.json()?;
    assert_eq!(listed["devices"].as_array().map(Vec::len), Some(2));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_join_does_not_lock_a_vault_opened_meanwhile() -> TestResult {
    let (host, _): (Server, Node) = creator().await?;
    let guest: Server = Server::start(VaultState::Unlocked).await?;
    let code: String = code_of(&host).await?;
    let location: String = guest.default_location.display().to_string();
    let started: Value = guest
        .post("/api/join", json!({ "code": code, "location": location }))
        .await?
        .json()?;
    host.post(
        "/api/devices/answer",
        json!({ "number": started["number"] }),
    )
    .await?;
    let ended: Value = confirm_join(&guest).await?;
    let shown: Value = guest.get("/api/status").await?.json()?;
    // The creator takes the PC out again, then has no reason to stay on the network.
    host.post("/api/devices/cancel", json!({})).await?;
    wait_for(&host, "/api/sync", |sync| sync["on"] == false).await?;
    assert!(
        ended["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("open"))
    );
    assert_eq!(shown["unlocked"], true);
    assert!(!guest.default_location.join("Fortress Vault").exists());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pc_with_a_locked_vault_joins_another_and_keeps_its_own() -> TestResult {
    let (host, _): (Server, Node) = creator().await?;
    let guest: Server = Server::start(VaultState::Unlocked).await?;
    let own: Value = guest.get("/api/status").await?.json()?;
    guest
        .post(
            "/api/devices/relay",
            json!({ "relay": "https://mine.example" }),
        )
        .await?;
    guest.post("/api/lock", json!({})).await?;
    let code: String = code_of(&host).await?;
    let location: String = guest.default_location.display().to_string();
    let started: Value = guest
        .post("/api/join", json!({ "code": code, "location": location }))
        .await?
        .json()?;
    host.post(
        "/api/devices/answer",
        json!({ "number": started["number"] }),
    )
    .await?;
    confirm_join(&guest).await?;
    let shown: Value = guest.get("/api/status").await?.json()?;
    let own_path: &str = own["vaultPath"].as_str().ok_or("no path")?;
    let relay_here: Option<String> = guest.state.0.config.sync_relay(own_path.as_ref())?;
    guest.grants.allow(GrantKind::Location, [own_path.into()])?;
    guest.post("/api/open", json!({ "path": own_path })).await?;
    let unlocked: Reply = guest
        .post("/api/unlock", json!({ "password": PASSWORD }))
        .await?;
    let back: Value = guest.get("/api/status").await?.json()?;
    assert_eq!(relay_here.as_deref(), Some("https://mine.example"));
    assert_ne!(shown["vaultPath"], own["vaultPath"]);
    assert_eq!(unlocked.status, 204);
    assert_eq!(back["vaultPath"], own["vaultPath"]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_vault_does_not_go_on_the_network_during_a_rekey() -> TestResult {
    let (host, _): (Server, Node) = creator().await?;
    host.state.0.rekey.mark_running()?;
    let started = host.state.start_sync(Alone::GoesOn).await;
    assert!(matches!(started, Ok(None)));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn joining_takes_a_picked_folder_without_a_vault_only() -> TestResult {
    let guest: Server = Server::start(VaultState::Missing).await?;
    let picked = guest.scratch.0.join("elsewhere");
    let join = json!({ "code": "fortress1-00", "location": picked.display().to_string() });
    let not_picked: Value = guest.post("/api/join", join.clone()).await?.json()?;
    fs::create_dir_all(picked.join("Fortress Vault"))?;
    guest.grants.allow(GrantKind::Location, [picked])?;
    let in_use: Value = guest.post("/api/join", join).await?.json()?;
    assert_eq!(
        not_picked["error"],
        "Choose the folder with the folder picker."
    );
    assert!(
        in_use["error"]
            .as_str()
            .is_some_and(|error| error.contains("already"))
    );
    Ok(())
}

#[tokio::test]
async fn a_file_that_is_not_here_answers_head_with_an_error() -> TestResult {
    let (host, node): (Server, Node) = creator().await?;
    let path: String = format!("/api/files/{}", node.id.as_str());
    let here: Reply = host.send(host.call("HEAD", &path)).await?;
    fs::remove_file(host.scratch.0.join("vault/blobs").join(node.id.as_str()))?;
    let gone: Reply = host.send(host.call("HEAD", &path)).await?;
    assert_eq!(here.status, 200);
    assert!(gone.status >= 400);
    Ok(())
}

#[tokio::test]
async fn a_relay_must_be_an_https_address_and_is_kept() -> TestResult {
    let (host, _): (Server, Node) = creator().await?;
    let plain: Reply = host
        .post(
            "/api/devices/relay",
            json!({ "relay": "http://mine.example" }),
        )
        .await?;
    let own: Reply = host
        .post(
            "/api/devices/relay",
            json!({ "relay": "https://mine.example" }),
        )
        .await?;
    let kept: Value = host.get("/api/devices").await?.json()?;
    host.post("/api/devices/relay", json!({ "relay": null }))
        .await?;
    let public: Value = host.get("/api/devices").await?.json()?;
    assert_eq!((plain.status, own.status), (400, 204));
    assert_eq!(kept["relay"], "https://mine.example");
    assert_eq!(public["relay"], Value::Null);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_vault_that_arrived_is_written_only_once_confirmed_and_a_cancel_drops_it() -> TestResult {
    let (host, _): (Server, Node) = creator().await?;
    let (guest, number): (Server, Value) = guest_of(&code_of(&host).await?).await?;
    let early: Reply = guest.post("/api/join/confirm", json!({})).await?;
    host.post("/api/devices/answer", json!({ "number": number }))
        .await?;
    wait_for(&guest, "/api/join", |join| join["state"] == "arrived").await?;
    let written: bool = guest.default_location.join("Fortress Vault").exists();
    let cancelled: Value = guest.post("/api/join/cancel", json!({})).await?.json()?;
    wait_for(&host, "/api/sync", |sync| {
        sync["pairing"]["state"] == "failed"
    })
    .await?;
    assert_eq!(early.status, 400);
    assert_eq!(cancelled["state"], "idle");
    assert!(!written && !guest.default_location.join("Fortress Vault").exists());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_code_can_be_typed_again_twice() -> TestResult {
    let (host, _): (Server, Node) = creator().await?;
    let (_guest, _): (Server, Value) = guest_of(&code_of(&host).await?).await?;
    let mut answers: Vec<(u16, Value)> = Vec::new();
    for _ in 0..3 {
        let wrong: Reply = host
            .post("/api/devices/answer", json!({ "number": "12345" }))
            .await?;
        let sync: Value = host.get("/api/sync").await?.json()?;
        answers.push((wrong.status, sync["pairing"]["state"].clone()));
    }
    assert_eq!(
        answers,
        [
            (400, json!("asking")),
            (400, json!("asking")),
            (400, json!("failed"))
        ]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pc_that_adds_another_is_found_nearby_until_its_code_is_used() -> TestResult {
    let (host, _): (Server, Node) = creator().await?;
    let before: Value = host.get("/api/join/nearby").await?.json()?;
    let code: String = code_of(&host).await?;
    let waiting: Value = host.get("/api/join/nearby").await?.json()?;
    let (_guest, _): (Server, Value) = guest_of(&code).await?;
    let used: Value = host.get("/api/join/nearby").await?.json()?;
    assert_eq!(before, json!([]));
    assert_eq!(waiting[0]["code"], json!(code));
    assert_eq!(used, json!([]));
    Ok(())
}

/// Past the default 5-minute auto-lock delay.
const IDLE: Duration = Duration::from_mins(5);

#[tokio::test(flavor = "multi_thread")]
async fn adding_a_pc_holds_off_the_idle_lock_until_it_ends() -> TestResult {
    let (host, _): (Server, Node) = creator().await?;
    code_of(&host).await?;
    host.time.set_input_idle(Some(IDLE));
    let during: bool = host
        .state
        .lock_if_idle(Instant::now() + IDLE)
        .map_err(|error| error.0)?;
    host.post("/api/devices/cancel", json!({})).await?;
    let after: bool = host
        .state
        .lock_if_idle(Instant::now() + IDLE)
        .map_err(|error| error.0)?;
    assert_eq!((during, after), (false, true));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn leaving_the_pc_locks_the_vault_even_while_a_pc_is_added() -> TestResult {
    let (host, _): (Server, Node) = creator().await?;
    code_of(&host).await?;
    assert!(crate::server::lock_on_leave(&host.state, "Windows locked"));
    Ok(())
}
