//! Shared folders: making one, letting someone in, what each may do, and leaving, between two
//! people over loopback.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

use super::devices::{POLLS, wait_for};
use super::{Fallible, Reply, Server, VaultState};
use crate::grants::GrantKind;
use fortress_core::index::Node;
use fortress_core::oplog::{Device, DeviceId, Devices, VaultId};
use fortress_core::testing::{PASSWORD, TestResult};

/// Ana, whose vault holds `secret.txt`, and her empty shared folder "Trip".
async fn ana() -> Fallible<(Server, String)> {
    let ana: Server = Server::start(VaultState::Unlocked).await?;
    ana.store("secret.txt", b"only for Ana").await?;
    let made: Value = ana
        .post("/api/shared", json!({ "name": "Trip", "me": "Ana" }))
        .await?
        .json()?;
    let id: &str = made["id"].as_str().ok_or("no folder")?;
    Ok((ana, id.to_owned()))
}

async fn invitation(host: &Server, id: &str, role: &str) -> Fallible<String> {
    host.confirm().await?;
    let reply: Value = host
        .post(&format!("/api/shared/{id}/invite"), json!({ "role": role }))
        .await?
        .json()?;
    Ok(reply["code"].as_str().ok_or("no code")?.to_owned())
}

/// `guest` joins the folder `id` of `host`, and has it open once this returns.
async fn join(host: &Server, id: &str, guest: &Server, role: &str) -> TestResult {
    let code: String = invitation(host, id, role).await?;
    let started: Value = guest
        .post("/api/shared/join", json!({ "code": code, "me": "Bo" }))
        .await?
        .json()?;
    host.post(
        &format!("/api/shared/{id}/devices/answer"),
        json!({ "number": started["number"] }),
    )
    .await?;
    wait_for(guest, "/api/join", |join| join["state"] == "arrived").await?;
    let ended: Value = guest.post("/api/join/confirm", json!({})).await?.json()?;
    if ended["state"] != "joined" {
        return Err(format!("the join ended {ended}").into());
    }
    Ok(())
}

async fn both(role: &str) -> Fallible<(Server, Server, String)> {
    let (host, id): (Server, String) = ana().await?;
    let guest: Server = Server::start(VaultState::Unlocked).await?;
    join(&host, &id, &guest, role).await?;
    Ok((host, guest, id))
}

/// Imports a file into the shared folder `id`; answers with it and where its original was.
async fn add(server: &Server, id: &str, name: &str, content: &[u8]) -> Fallible<(Reply, PathBuf)> {
    let path: PathBuf = server.original(name, content)?;
    server.grants.allow(GrantKind::Import, [path.clone()])?;
    let reply: Reply = server
        .post(
            &format!("/api/shared/{id}/import"),
            json!({ "paths": [path.display().to_string()] }),
        )
        .await?;
    server.wait_for_import().await?;
    Ok((reply, path))
}

fn holds(nodes: &Value, name: &str) -> bool {
    nodes
        .as_array()
        .is_some_and(|nodes| nodes.iter().any(|node| node["name"] == name))
}

async fn wait_for_file(server: &Server, id: &str, name: &str) -> Fallible<Value> {
    let nodes: Value = wait_for(server, &format!("/api/shared/{id}/nodes"), |nodes| {
        holds(nodes, name)
    })
    .await?;
    let node: &Value = nodes
        .as_array()
        .and_then(|nodes| nodes.iter().find(|node| node["name"] == name))
        .ok_or("no file")?;
    Ok(node.clone())
}

/// The file at `path`, once its content arrived.
async fn read_once_here(server: &Server, path: &str) -> Fallible<Reply> {
    for _ in 0..POLLS {
        let reply: Reply = server.get(path).await?;
        if reply.status == 200 {
            return Ok(reply);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(format!("{path} did not arrive").into())
}

async fn role_of(server: &Server) -> Fallible<Value> {
    let folders: Value = server.get("/api/shared").await?.json()?;
    Ok(folders[0]["role"].clone())
}

#[tokio::test(flavor = "multi_thread")]
async fn someone_who_joins_a_folder_gets_its_files_and_nothing_else_of_the_vault() -> TestResult {
    let (host, id): (Server, String) = ana().await?;
    let (_, original): (Reply, PathBuf) = add(&host, &id, "plan.txt", b"the plan").await?;
    let guest: Server = Server::start(VaultState::Unlocked).await?;
    join(&host, &id, &guest, "editor").await?;
    let file: Value = wait_for_file(&guest, &id, "plan.txt").await?;
    let path: String = format!(
        "/api/shared/{id}/files/{}",
        file["id"].as_str().ok_or("no id")?
    );
    let read: Reply = read_once_here(&guest, &path).await?;
    let own: Vec<Node> = guest.nodes().await?;
    let people: Value = host
        .get(&format!("/api/shared/{id}/people"))
        .await?
        .json()?;
    let names: Vec<&str> = people
        .as_array()
        .ok_or("no people")?
        .iter()
        .filter_map(|person| person["name"].as_str())
        .collect();
    assert_eq!(read.body, b"the plan");
    assert_eq!(own.len(), 0);
    assert!(original.exists());
    assert_eq!(names.len(), 2);
    assert!(names.contains(&"Ana") && names.contains(&"Bo"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn joining_a_folder_keeps_the_key_this_pc_already_had_for_it() -> TestResult {
    let (host, id): (Server, String) = ana().await?;
    let guest: Server = Server::start(VaultState::Unlocked).await?;
    let (vault, known): (VaultId, Device) = (VaultId::try_from(id.clone())?, Device::generate()?);
    let devices: Devices = Devices::new(guest.scratch.0.join("devices"));
    devices.save(&vault, &known)?;
    join(&host, &id, &guest, "editor").await?;
    let apart: Vec<DeviceId> = devices.apart(&vault)?.iter().map(Device::id).collect();
    assert_eq!(apart, [known.id()]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_version_of_a_shared_file_is_told_in_the_activity() -> TestResult {
    let (ana, id): (Server, String) = ana().await?;
    let nodes: String = format!("/api/shared/{id}/nodes");
    let import: String = format!("/api/shared/{id}/import");
    add(&ana, &id, "plan.txt", b"the plan").await?;
    let old: Value = wait_for_file(&ana, &id, "plan.txt").await?["id"].clone();
    let path: PathBuf = ana.original("better.txt", b"a better plan")?;
    let paths: [String; 1] = [path.display().to_string()];
    ana.grants.allow(GrantKind::Import, [path])?;
    let replaced: Reply = ana
        .post(&import, json!({ "replaces": old, "paths": paths }))
        .await?;
    ana.wait_for_import().await?;
    let two: Reply = ana
        .post(&import, json!({ "replaces": old, "paths": [] }))
        .await?;
    let listed: Value = ana.get(&nodes).await?.json()?;
    let told: Value = ana
        .get(&format!("/api/shared/{id}/activity"))
        .await?
        .json()?;
    let actions: Vec<&Value> = told
        .as_array()
        .ok_or("no activity")?
        .iter()
        .map(|deed| &deed["action"])
        .collect();
    assert_eq!((replaced.status, two.status), (200, 400));
    assert_eq!(listed.as_array().map(Vec::len), Some(2));
    assert!(!holds(&listed, "better.txt"));
    assert!(actions.contains(&&json!("added")) && actions.contains(&&json!("trashed")));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_adds_nothing_until_they_may_edit() -> TestResult {
    let (host, guest, id): (Server, Server, String) = both("viewer").await?;
    add(&guest, &id, "refused.txt", b"no").await?;
    let before: Value = guest
        .get(&format!("/api/shared/{id}/nodes"))
        .await?
        .json()?;
    let people: Value = host
        .get(&format!("/api/shared/{id}/people"))
        .await?
        .json()?;
    let bo: Value = people
        .as_array()
        .and_then(|people| people.iter().find(|person| person["isMe"] == false))
        .ok_or("no guest")?["id"]
        .clone();
    host.confirm().await?;
    let changed: Reply = host
        .post(
            &format!("/api/shared/{id}/role"),
            json!({ "id": bo, "role": "editor" }),
        )
        .await?;
    wait_for(&guest, "/api/shared", |folders| {
        folders[0]["role"] == "editor"
    })
    .await?;
    add(&guest, &id, "photo.txt", b"a photo").await?;
    wait_for_file(&host, &id, "photo.txt").await?;
    assert_eq!(before, json!([]));
    assert_eq!(changed.status, 204);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn someone_removed_keeps_what_they_have_and_gets_nothing_new() -> TestResult {
    let (host, guest, id): (Server, Server, String) = both("editor").await?;
    add(&host, &id, "before.txt", b"before").await?;
    wait_for_file(&guest, &id, "before.txt").await?;
    let people: Value = host
        .get(&format!("/api/shared/{id}/people"))
        .await?
        .json()?;
    let bo: Value = people
        .as_array()
        .and_then(|people| people.iter().find(|person| person["isMe"] == false))
        .ok_or("no guest")?["id"]
        .clone();
    host.confirm().await?;
    host.post(
        &format!("/api/shared/{id}/role"),
        json!({ "id": bo, "role": null }),
    )
    .await?;
    add(&host, &id, "after.txt", b"after").await?;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let nodes: Value = guest
        .get(&format!("/api/shared/{id}/nodes"))
        .await?
        .json()?;
    assert!(holds(&nodes, "before.txt"));
    assert!(!holds(&nodes, "after.txt"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_folder_locks_and_opens_with_the_vault() -> TestResult {
    let (host, id): (Server, String) = ana().await?;
    add(&host, &id, "plan.txt", b"the plan").await?;
    let nodes: String = format!("/api/shared/{id}/nodes");
    host.post("/api/lock", json!({})).await?;
    let locked: (u16, u16) = (
        host.get(&nodes).await?.status,
        host.get("/api/shared").await?.status,
    );
    host.post("/api/unlock", json!({ "password": PASSWORD }))
        .await?;
    let folders: Value = host.get("/api/shared").await?.json()?;
    let reopened: Value = host.get(&nodes).await?.json()?;
    assert_eq!(locked, (400, 423));
    assert_eq!(folders[0]["name"], "Trip");
    assert_eq!(folders[0]["state"], "open");
    assert_eq!(folders[0]["role"], "owner");
    assert!(holds(&reopened, "plan.txt"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn items_of_the_vault_are_copied_into_a_shared_folder_once_confirmed() -> TestResult {
    let (host, id): (Server, String) = ana().await?;
    let own: Vec<Node> = host.nodes().await?;
    let body: Value = json!({ "ids": [own[0].id.as_str()], "from": null, "to": id });
    let unconfirmed: Reply = host.post("/api/copy", body.clone()).await?;
    host.confirm().await?;
    let started: Reply = host.post("/api/copy", body).await?;
    host.wait_until_done("/api/copy").await?;
    let copied: Value = host.get(&format!("/api/shared/{id}/nodes")).await?.json()?;
    assert_eq!((unconfirmed.status, started.status), (403, 200));
    assert!(holds(&copied, "secret.txt"));
    assert_eq!(host.nodes().await?.len(), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_holds_the_shared_folders_too() -> TestResult {
    let (host, id): (Server, String) = ana().await?;
    add(&host, &id, "plan.txt", b"the plan").await?;
    let drive: PathBuf = host.export_folder()?;
    host.grants.allow(GrantKind::Backup, [drive.clone()])?;
    host.post(
        "/api/backup",
        json!({ "destination": drive.display().to_string() }),
    )
    .await?;
    host.wait_until_done("/api/backup").await?;
    let progress: Value = host.get("/api/backup").await?.json()?;
    let copy: PathBuf = drive
        .join("Fortress Vault")
        .join("shared")
        .join(&id)
        .join("Fortress Vault");
    assert_eq!(progress["failures"], json!([]));
    assert_eq!(progress["doneFiles"], progress["totalFiles"]);
    assert_eq!(std::fs::read_dir(copy.join("blobs"))?.count(), 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn leaving_a_folder_removes_it_from_this_pc_only() -> TestResult {
    let (host, guest, id): (Server, Server, String) = both("editor").await?;
    host.confirm().await?;
    let needed: Reply = host.post("/api/shared/leave", json!({ "id": id })).await?;
    let unconfirmed: Reply = guest.post("/api/shared/leave", json!({ "id": id })).await?;
    guest.confirm().await?;
    let left: Reply = guest.post("/api/shared/leave", json!({ "id": id })).await?;
    let folders: Value = guest.get("/api/shared").await?.json()?;
    assert_eq!((needed.status, unconfirmed.status), (400, 403));
    assert_eq!(left.status, 204);
    assert_eq!(folders, json!([]));
    assert!(
        !guest
            .scratch
            .0
            .join("vault")
            .join("shared")
            .join(&id)
            .exists()
    );
    assert_eq!(role_of(&host).await?, "owner");
    join(&host, &id, &guest, "viewer").await?;
    assert_eq!(role_of(&guest).await?, "viewer");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_invitation_is_only_good_for_what_it_was_made_for() -> TestResult {
    let (host, id): (Server, String) = ana().await?;
    let unconfirmed: Reply = host
        .post(
            &format!("/api/shared/{id}/invite"),
            json!({ "role": "viewer" }),
        )
        .await?;
    let code: String = invitation(&host, &id, "viewer").await?;
    let new_pc: Server = Server::start(VaultState::Missing).await?;
    let location: String = new_pc.default_location.display().to_string();
    let as_vault: Reply = new_pc
        .post("/api/join", json!({ "code": code, "location": location }))
        .await?;
    let without_vault: Reply = new_pc
        .post("/api/shared/join", json!({ "code": code, "me": "Bo" }))
        .await?;
    let own: Reply = host
        .post(
            "/api/shared/join",
            json!({ "code": fortress_sync::sample_code(), "me": "Ana" }),
        )
        .await?;
    assert_eq!(unconfirmed.status, 403);
    assert_eq!(as_vault.status, 400);
    assert_eq!(without_vault.status, 409);
    assert_eq!(own.status, 400);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_shared_is_reachable_while_only_chosen_files_are_shown() -> TestResult {
    let (host, id): (Server, String) = ana().await?;
    let own: Vec<Node> = host.nodes().await?;
    host.post("/api/show", json!({ "ids": [own[0].id.as_str()] }))
        .await?;
    let refused: [u16; 3] = [
        host.get("/api/shared").await?.status,
        host.get(&format!("/api/shared/{id}/nodes")).await?.status,
        host.get(&format!("/api/shared/{id}/people")).await?.status,
    ];
    assert_eq!(refused, [403; 3]);
    Ok(())
}
