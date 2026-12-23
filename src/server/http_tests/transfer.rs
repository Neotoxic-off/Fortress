//! Import, export, check and backup jobs.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Fallible, Reply, Server, VaultState};
use crate::grants::GrantKind;
use fortress_core::config::vault_root;
use fortress_core::index::Node;
use fortress_core::testing::{FAST_KDF, PASSWORD, TestResult};
use fortress_core::vault::Vault;

#[tokio::test]
async fn import_of_a_path_never_granted_is_rejected_and_keeps_the_original() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let path: PathBuf = server.original("secret.txt", b"keep me")?;
    let reply: Reply = server.import(&path).await?;
    assert_eq!(reply.status, 400);
    assert!(path.exists());
    Ok(())
}

#[tokio::test]
async fn import_of_a_path_granted_only_as_a_location_is_rejected() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let path: PathBuf = server.original("folder.txt", b"keep me")?;
    server.grants.allow(GrantKind::Location, [path.clone()])?;
    let reply: Reply = server.import(&path).await?;
    assert_eq!(reply.status, 400);
    assert!(path.exists());
    Ok(())
}

#[tokio::test]
async fn import_of_a_granted_path_moves_it_into_the_vault() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let path: PathBuf = server.original("photo.txt", b"moved")?;
    server.grants.allow(GrantKind::Import, [path.clone()])?;
    let reply: Reply = server.import(&path).await?;
    server.wait_for_import().await?;
    let names: Vec<String> = server
        .nodes()
        .await?
        .into_iter()
        .map(|node| node.name)
        .collect();
    assert_eq!(reply.status, 200);
    assert!(!path.exists());
    assert_eq!(names, ["photo.txt"]);
    Ok(())
}

/// Imports a second copy of stored content and waits until the run asks about it.
async fn import_a_copy(server: &Server) -> Fallible<PathBuf> {
    server.store("first.txt", b"same bytes").await?;
    let copy: PathBuf = server.original("copy.txt", b"same bytes")?;
    server.grants.allow(GrantKind::Import, [copy.clone()])?;
    server.import(&copy).await?;
    for _ in 0..super::MAX_POLLS {
        let progress: Value = server.get("/api/import").await?.json()?;
        if progress["duplicates"] == 1 {
            return Ok(copy);
        }
        tokio::task::spawn_blocking(|| std::thread::sleep(super::POLL_INTERVAL)).await?;
    }
    Err("the import never asked about the copy".into())
}

#[tokio::test]
async fn import_of_content_already_in_the_vault_skipped_on_answer_keeps_the_original() -> TestResult
{
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let copy: PathBuf = import_a_copy(&server).await?;
    let reply: Reply = server
        .post("/api/import/duplicates", json!({ "import": false }))
        .await?;
    server.wait_for_import().await?;
    let names: Vec<String> = server
        .nodes()
        .await?
        .into_iter()
        .map(|node| node.name)
        .collect();
    assert_eq!(reply.status, 200);
    assert_eq!(names, ["first.txt"]);
    assert!(copy.exists());
    Ok(())
}

#[tokio::test]
async fn import_of_content_already_in_the_vault_imported_anyway_on_answer() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let copy: PathBuf = import_a_copy(&server).await?;
    server
        .post("/api/import/duplicates", json!({ "import": true }))
        .await?;
    server.wait_for_import().await?;
    assert_eq!(server.nodes().await?.len(), 2);
    assert!(!copy.exists());
    Ok(())
}

#[tokio::test]
async fn answer_about_duplicates_while_nothing_asks_is_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let reply: Reply = server
        .post("/api/import/duplicates", json!({ "import": true }))
        .await?;
    assert_eq!(reply.status, 400);
    Ok(())
}

#[tokio::test]
async fn imported_file_lists_taken_as_null_when_it_holds_no_photo_date() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.store("notes.txt", b"plain").await?;
    let nodes: Value = server.get("/api/nodes").await?.json()?;
    assert_eq!(nodes[0].get("taken"), Some(&Value::Null));
    Ok(())
}

#[tokio::test]
async fn import_while_locked_is_refused_with_locked() -> TestResult {
    let server: Server = Server::start(VaultState::Locked).await?;
    let path: PathBuf = server.original("photo.txt", b"stays")?;
    server.grants.allow(GrantKind::Import, [path.clone()])?;
    let reply: Reply = server.import(&path).await?;
    assert_eq!(reply.status, 423);
    assert!(path.exists());
    Ok(())
}

#[tokio::test]
async fn lock_during_an_import_is_refused_and_keeps_the_vault_unlocked() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.state.0.importer.mark_running()?;
    let reply: Reply = server.send(server.call("POST", "/api/lock")).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.json::<Value>()?["error"],
        "Wait for the import to finish first."
    );
    assert_eq!(server.get("/api/nodes").await?.status, 200);
    Ok(())
}

#[tokio::test]
async fn export_to_a_folder_never_picked_is_rejected_and_writes_nothing() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let node: Node = server.store("notes.txt", b"secret").await?;
    let folder: PathBuf = server.export_folder()?;
    let reply: Reply = server.export(&node, &folder).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(fs::read_dir(&folder)?.count(), 0);
    Ok(())
}

#[tokio::test]
async fn export_to_a_folder_picked_only_for_import_or_as_a_location_is_rejected() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let node: Node = server.store("notes.txt", b"secret").await?;
    let folder: PathBuf = server.export_folder()?;
    server.grants.allow(GrantKind::Import, [folder.clone()])?;
    server.grants.allow(GrantKind::Location, [folder.clone()])?;
    let reply: Reply = server.export(&node, &folder).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(fs::read_dir(&folder)?.count(), 0);
    Ok(())
}

#[tokio::test]
async fn export_to_a_picked_folder_writes_an_unencrypted_copy_and_keeps_the_item() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let node: Node = server.store("notes.txt", b"plain words").await?;
    let folder: PathBuf = server.export_folder()?;
    server.grants.allow(GrantKind::Export, [folder.clone()])?;
    let reply: Reply = server.export(&node, &folder).await?;
    server.wait_until_done("/api/export").await?;
    assert_eq!(reply.status, 200);
    assert_eq!(fs::read(folder.join("notes.txt"))?, b"plain words");
    assert_eq!(server.nodes().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn export_with_clean_photos_writes_the_photo_without_its_comment() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let photo: [u8; 10] = [0xFF, 0xD8, 0xFF, 0xFE, 0x00, 0x04, b'h', b'i', 0xFF, 0xD9];
    let node: Node = server.store("photo.jpg", &photo).await?;
    let folder: PathBuf = server.export_folder()?;
    server.grants.allow(GrantKind::Export, [folder.clone()])?;
    server.export(&node, &folder).await?;
    server.wait_until_done("/api/export").await?;
    assert_eq!(
        fs::read(folder.join("photo.jpg"))?,
        [0xFF, 0xD8, 0xFF, 0xD9]
    );
    Ok(())
}

#[tokio::test]
async fn export_into_the_vault_folder_is_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let node: Node = server.store("notes.txt", b"secret").await?;
    let inside: PathBuf = server.scratch.0.join("vault").join("blobs");
    server.grants.allow(GrantKind::Export, [inside.clone()])?;
    let reply: Reply = server.export(&node, &inside).await?;
    assert_eq!(reply.status, 400);
    assert!(!inside.join("notes.txt").exists());
    Ok(())
}

#[tokio::test]
async fn lock_during_an_export_is_refused_and_keeps_the_vault_unlocked() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.state.0.exporter.mark_running()?;
    let reply: Reply = server.send(server.call("POST", "/api/lock")).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.json::<Value>()?["error"],
        "Wait for the export to finish first."
    );
    assert_eq!(server.get("/api/nodes").await?.status, 200);
    Ok(())
}

/// A lock ends any confirmation, so the confirmation is asked for first.
#[tokio::test]
async fn export_while_locked_is_refused_and_writes_nothing() -> TestResult {
    let server: Server = Server::start(VaultState::Locked).await?;
    let folder: PathBuf = server.export_folder()?;
    server.grants.allow(GrantKind::Export, [folder.clone()])?;
    let body: Value = json!({
        "ids": ["0123456789abcdef0123456789abcdef"],
        "destination": folder.display().to_string(),
        "cleanPhotos": true,
    });
    let reply: Reply = server.post("/api/export", body).await?;
    assert_eq!(reply.status, 403);
    assert_eq!(fs::read_dir(&folder)?.count(), 0);
    Ok(())
}

#[tokio::test]
async fn export_of_a_trashed_item_is_not_found_and_writes_nothing() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let node: Node = server.store("notes.txt", b"trashed").await?;
    server.trash(&node).await?;
    let folder: PathBuf = server.export_folder()?;
    server.grants.allow(GrantKind::Export, [folder.clone()])?;
    let reply: Reply = server.export(&node, &folder).await?;
    assert_eq!(reply.status, 404);
    assert_eq!(fs::read_dir(&folder)?.count(), 0);
    Ok(())
}

#[derive(Deserialize)]
struct Failure {
    path: String,
}

#[derive(Deserialize)]
struct Finished {
    failures: Vec<Failure>,
}

impl Server {
    /// The folder a test picks as backup destination, granted as the backup picker does.
    pub(super) fn backup_drive(&self) -> Fallible<PathBuf> {
        let drive: PathBuf = self.scratch.0.join("Backup drive");
        fs::create_dir_all(&drive)?;
        self.grants.allow(GrantKind::Backup, [drive.clone()])?;
        Ok(drive)
    }

    pub(super) async fn back_up(&self, destination: &Path) -> Fallible<Reply> {
        let body: Value = json!({ "destination": destination.display().to_string() });
        self.post("/api/backup", body).await
    }

    /// Waits for the job at `path` to end and returns the paths of its failures.
    async fn finished(&self, path: &str) -> Fallible<Vec<String>> {
        self.wait_until_done(path).await?;
        let progress: Finished = self.get(path).await?.json()?;
        Ok(progress
            .failures
            .into_iter()
            .map(|failure| failure.path)
            .collect())
    }
}

#[tokio::test]
async fn check_reports_a_file_whose_blob_is_missing_and_keeps_it_listed() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let node: Node = server.store("notes.txt", b"gone").await?;
    fs::remove_file(
        server
            .scratch
            .0
            .join("vault")
            .join("blobs")
            .join(node.id.as_str()),
    )?;
    let started: Reply = server.post("/api/check", json!({})).await?;
    let failures: Vec<String> = server.finished("/api/check").await?;
    assert_eq!(started.status, 200);
    assert_eq!(failures, ["notes.txt"]);
    assert_eq!(server.nodes().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn check_or_backup_of_a_locked_vault_is_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Locked).await?;
    let drive: PathBuf = server.backup_drive()?;
    let statuses: [u16; 2] = [
        server.post("/api/check", json!({})).await?.status,
        server.back_up(&drive).await?.status,
    ];
    assert_eq!(statuses, [423, 423]);
    Ok(())
}

#[tokio::test]
async fn check_and_backup_without_a_cookie_are_unauthorized() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let statuses: [u16; 2] = [
        server
            .send(server.anonymous_post("/api/check"))
            .await?
            .status,
        server
            .send(server.anonymous_post("/api/backup"))
            .await?
            .status,
    ];
    assert_eq!(statuses, [401, 401]);
    Ok(())
}

#[tokio::test]
async fn backup_to_a_folder_not_picked_for_it_is_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let folder: PathBuf = server.export_folder()?;
    server.grants.allow(GrantKind::Export, [folder.clone()])?;
    let reply: Reply = server.back_up(&folder).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.json::<Value>()?["error"],
        "Choose the backup folder with the folder picker."
    );
    Ok(())
}

#[tokio::test]
async fn backup_to_a_picked_folder_writes_a_vault_that_opens_with_the_password() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.store("notes.txt", b"backed up").await?;
    let drive: PathBuf = server.backup_drive()?;
    let reply: Reply = server.back_up(&drive).await?;
    let failures: Vec<String> = server.finished("/api/backup").await?;
    let copy: Vault = Vault::new(vault_root(&drive), FAST_KDF);
    copy.unlock(PASSWORD)?;
    assert_eq!(reply.status, 200);
    assert_eq!(failures, Vec::<String>::new());
    assert_eq!(copy.nodes()?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn status_gives_the_time_of_the_last_backup_once_one_finished() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.store("notes.txt", b"backed up").await?;
    let before: Value = server.get("/api/status").await?.json()?;
    let started: u64 = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let drive: PathBuf = server.backup_drive()?;
    server.back_up(&drive).await?;
    server.finished("/api/backup").await?;
    let after: Value = server.get("/api/status").await?.json()?;
    assert_eq!(before["lastBackup"], Value::Null);
    assert_eq!(before["holdsFiles"], true);
    assert!(after["lastBackup"].as_u64() >= Some(started));
    Ok(())
}

#[tokio::test]
async fn backup_without_a_folder_goes_where_the_last_one_went() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let again: Value = json!({ "destination": null });
    let never: Reply = server.post("/api/backup", again.clone()).await?;
    let drive: PathBuf = server.backup_drive()?;
    server.back_up(&drive).await?;
    server.finished("/api/backup").await?;
    let status: Value = server.get("/api/status").await?.json()?;
    server.store("notes.txt", b"added since").await?;
    let started: Reply = server.post("/api/backup", again.clone()).await?;
    let failures: Vec<String> = server.finished("/api/backup").await?;
    let copy: Vault = Vault::new(vault_root(&drive), FAST_KDF);
    copy.unlock(PASSWORD)?;
    let held: usize = copy.nodes()?.len();
    drop(copy);
    fs::rename(&drive, server.scratch.0.join("Unplugged"))?;
    let away: Reply = server.post("/api/backup", again).await?;
    assert_eq!((never.status, started.status, away.status), (400, 200, 400));
    assert_eq!(
        status["backupFolder"],
        vault_root(&drive).display().to_string()
    );
    assert_eq!((failures.len(), held), (0, 1));
    assert!(!drive.exists());
    Ok(())
}

#[tokio::test]
async fn repair_from_a_picked_backup_puts_a_missing_file_back() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let node: Node = server.store("notes.txt", b"backed up").await?;
    let drive: PathBuf = server.backup_drive()?;
    server.back_up(&drive).await?;
    server.finished("/api/backup").await?;
    let blobs: PathBuf = server.scratch.0.join("vault").join("blobs");
    fs::remove_file(blobs.join(node.id.as_str()))?;
    let body: Value = json!({ "source": drive.display().to_string() });
    let not_picked: Reply = server.post("/api/repair", body.clone()).await?;
    server.grants.allow(GrantKind::Repair, [drive])?;
    let started: Reply = server.post("/api/repair", body).await?;
    let failures: Vec<String> = server.finished("/api/repair").await?;
    let progress: Value = server.get("/api/repair").await?.json()?;
    let file: Reply = server
        .get(&format!("/api/files/{}", node.id.as_str()))
        .await?;
    assert_eq!((not_picked.status, started.status), (400, 200));
    assert_eq!((failures.len(), &progress["repaired"]), (0, &json!(1)));
    assert_eq!(file.body, b"backed up");
    Ok(())
}

#[tokio::test]
async fn lock_during_a_repair_is_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.state.0.repair.mark_running()?;
    let reply: Reply = server.send(server.call("POST", "/api/lock")).await?;
    assert_eq!(
        reply.json::<Value>()?["error"],
        "Wait for the repair to finish first."
    );
    Ok(())
}

#[tokio::test]
async fn backup_that_finished_is_not_reported_failed_when_its_time_cannot_be_saved() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.store("notes.txt", b"backed up").await?;
    // The settings file is written through config.tmp: a folder there makes that fail.
    fs::create_dir_all(server.scratch.0.join("config.tmp"))?;
    let drive: PathBuf = server.backup_drive()?;
    server.back_up(&drive).await?;
    let failures: Vec<String> = server.finished("/api/backup").await?;
    assert_eq!(failures, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn backup_inside_the_vault_is_refused_and_the_grant_is_used_up() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let inside: PathBuf = server.scratch.0.join("vault").join("blobs");
    server.grants.allow(GrantKind::Backup, [inside.clone()])?;
    let reply: Reply = server.back_up(&inside).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.json::<Value>()?["error"],
        "Choose a folder outside the Fortress vault."
    );
    assert!(!server.grants.contains(GrantKind::Backup, &inside)?);
    Ok(())
}

#[tokio::test]
async fn lock_during_a_check_is_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.state.0.checker.mark_running()?;
    let reply: Reply = server.send(server.call("POST", "/api/lock")).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.json::<Value>()?["error"],
        "Wait for the check to finish first."
    );
    Ok(())
}

#[tokio::test]
async fn setup_during_a_backup_is_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    server.state.0.backup.mark_running()?;
    let body: Value = json!({
        "location": server.default_location.display().to_string(),
        "password": PASSWORD,
    });
    let reply: Reply = server.post("/api/setup", body).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.json::<Value>()?["error"],
        "Wait for the backup to finish first."
    );
    Ok(())
}

#[tokio::test]
async fn backup_while_one_runs_is_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.state.0.backup.mark_running()?;
    let drive: PathBuf = server.backup_drive()?;
    let reply: Reply = server.back_up(&drive).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.json::<Value>()?["error"],
        "Wait for the backup to finish first."
    );
    Ok(())
}

#[tokio::test]
async fn cancel_import_and_export_without_a_cookie_are_unauthorized() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let statuses: [u16; 2] = [
        server
            .send(server.anonymous_post("/api/import/cancel"))
            .await?
            .status,
        server
            .send(server.anonymous_post("/api/export/cancel"))
            .await?
            .status,
    ];
    assert_eq!(statuses, [401, 401]);
    Ok(())
}

#[tokio::test]
async fn cancel_during_an_import_reports_it_cancelled_while_it_stops() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.state.0.importer.mark_running()?;
    let reply: Reply = server.post("/api/import/cancel", json!({})).await?;
    assert_eq!(reply.status, 200);
    let progress: Value = reply.json::<Value>()?;
    assert_eq!(
        (&progress["running"], &progress["cancelled"]),
        (&json!(true), &json!(true))
    );
    Ok(())
}

#[tokio::test]
async fn import_while_a_cancelled_import_stops_is_refused_and_keeps_the_original() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.state.0.importer.mark_running()?;
    server.post("/api/import/cancel", json!({})).await?;
    let path: PathBuf = server.original("late.txt", b"keep me")?;
    server.grants.allow(GrantKind::Import, [path.clone()])?;
    let reply: Reply = server.import(&path).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.json::<Value>()?["error"],
        "Wait for the cancelled import to stop first."
    );
    assert!(path.exists());
    Ok(())
}

#[tokio::test]
async fn cancel_during_an_export_reports_it_cancelled_while_it_stops() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.state.0.exporter.mark_running()?;
    let reply: Reply = server.post("/api/export/cancel", json!({})).await?;
    assert_eq!(reply.status, 200);
    let progress: Value = reply.json::<Value>()?;
    assert_eq!(
        (&progress["running"], &progress["cancelled"]),
        (&json!(true), &json!(true))
    );
    Ok(())
}

#[tokio::test]
async fn cancel_while_no_import_runs_reports_nothing_cancelled() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let reply: Reply = server.post("/api/import/cancel", json!({})).await?;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.json::<Value>()?["cancelled"], json!(false));
    Ok(())
}
