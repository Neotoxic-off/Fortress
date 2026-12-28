//! Items sent from Explorer: the menu setting, and the question before anything is imported.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Call, Fallible, Platform, Reply, Server, VaultState};
use crate::handoff::Item;
use fortress_core::index::{Node, NodeId};
use fortress_core::path_text::plain_path;
use fortress_core::testing::{PASSWORD, TestResult};

impl Server {
    /// What the watcher does once a selection is complete.
    fn hand_over(&self, items: &[&Path]) -> TestResult {
        let items = items
            .iter()
            .map(|item| Item::resolve(item.display().to_string()));
        let start: Instant = Instant::now();
        self.handoffs.gather(items.collect(), start)?;
        let quiet: Instant = start + Duration::from_secs(1);
        self.handoffs.gather(Vec::new(), quiet)?;
        Ok(())
    }

    async fn offer(&self) -> Fallible<Value> {
        self.get("/api/handoff").await?.json()
    }

    async fn answer(&self, answer: &str, id: &Value) -> Fallible<Reply> {
        self.post(&format!("/api/handoff/{answer}"), json!({ "id": id }))
            .await
    }

    /// Hands the items over, agrees to the question and waits for the import to end.
    async fn add_from_explorer(&self, items: &[&Path]) -> TestResult {
        self.hand_over(items)?;
        let offer: Value = self.offer().await?;
        let reply: Reply = self.answer("confirm", &offer["id"]).await?;
        if reply.status != 200 {
            return Err(format!("confirm answered {}", reply.status).into());
        }
        self.wait_for_import().await
    }
}

/// The path as the server shows it: links and short names resolved.
fn real(path: &Path) -> Fallible<String> {
    Ok(plain_path(&path.canonicalize()?).ok_or("not Unicode")?)
}

fn offered_paths(offer: &Value) -> Vec<&str> {
    offer["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["path"].as_str())
        .collect()
}

fn named<'a>(nodes: &'a [Node], name: &str) -> Fallible<&'a Node> {
    nodes
        .iter()
        .find(|node| node.name == name)
        .ok_or_else(|| format!("{name} is not in the vault").into())
}

#[tokio::test]
async fn explorer_menu_is_off_until_turned_on_and_off_again() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let path: &str = "/api/explorer-menu";
    let before: Value = server.get(path).await?.json()?;
    server.put(path, json!({ "enabled": true })).await?;
    let on: Value = server.get(path).await?.json()?;
    let keys_on: usize = server.registry.keys()?.len();
    let off: Reply = server.put(path, json!({ "enabled": false })).await?;
    assert_eq!(before, json!({ "enabled": false }));
    assert_eq!((on, keys_on), (json!({ "enabled": true }), 2));
    assert_eq!(off.json::<Value>()?, json!({ "enabled": false }));
    assert_eq!(server.registry.keys()?.len(), 0);
    Ok(())
}

#[tokio::test]
async fn explorer_menu_and_handoff_without_a_cookie_are_unauthorized() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let mut statuses: Vec<u16> = Vec::new();
    for (method, path) in [
        ("PUT", "/api/explorer-menu"),
        ("GET", "/api/handoff"),
        ("POST", "/api/handoff/confirm"),
        ("POST", "/api/handoff/decline"),
    ] {
        let call: Call = Call {
            cookie: None,
            json: Some(json!({ "enabled": true, "id": "x" })),
            ..server.call(method, path)
        };
        statuses.push(server.send(call).await?.status);
    }
    assert_eq!(statuses, [401; 4]);
    assert_eq!(server.registry.keys()?.len(), 0);
    Ok(())
}

#[tokio::test]
async fn handoff_confirmed_moves_the_whole_batch_into_unsorted() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let one: PathBuf = server.original("one.txt", b"1")?;
    let two: PathBuf = server.original("it's two.txt", b"2")?;
    let sources: [PathBuf; 2] = [real(&one)?, real(&two)?].map(std::path::PathBuf::from);
    server.add_from_explorer(&[&one, &two]).await?;
    let recorded: Vec<PathBuf> = server
        .state
        .imported_sources()
        .map_err(|error| error.0)?
        .clone();
    let nodes: Vec<Node> = server.nodes().await?;
    let unsorted: &Node = named(&nodes, "Unsorted")?;
    let inside: Option<&NodeId> = Some(&unsorted.id);
    assert_eq!(unsorted.parent, None);
    assert_eq!(named(&nodes, "one.txt")?.parent.as_ref(), inside);
    assert_eq!(named(&nodes, "it's two.txt")?.parent.as_ref(), inside);
    assert!(!one.exists() && !two.exists());
    assert_eq!(recorded, sources);
    assert_eq!(server.offer().await?, Value::Null);
    Ok(())
}

#[tokio::test]
async fn handoff_reuses_the_unsorted_folder() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    for name in ["one.txt", "two.txt"] {
        let item: PathBuf = server.original(name, name.as_bytes())?;
        server.add_from_explorer(&[&item]).await?;
    }
    assert_eq!(server.nodes().await?.len(), 3);
    Ok(())
}

#[tokio::test]
async fn handoff_with_unsorted_in_the_trash_makes_a_new_one() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let one: PathBuf = server.original("one.txt", b"1")?;
    server.add_from_explorer(&[&one]).await?;
    let nodes: Vec<Node> = server.nodes().await?;
    let trashed: &Node = named(&nodes, "Unsorted")?;
    server.trash(trashed).await?;
    let two: PathBuf = server.original("two.txt", b"2")?;
    server.add_from_explorer(&[&two]).await?;
    let nodes: Vec<Node> = server.nodes().await?;
    let parent: Option<&NodeId> = named(&nodes, "two.txt")?.parent.as_ref();
    assert!(parent.is_some() && parent != Some(&trashed.id));
    Ok(())
}

#[tokio::test]
async fn handoff_offers_the_paths_and_touches_nothing_before_an_answer() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let item: PathBuf = server.original("one.txt", b"1")?;
    server.hand_over(&[&item])?;
    let shown: String = real(&item)?;
    let offer: Value = server.offer().await?;
    let unasked: Reply = server.import(&item).await?;
    assert_eq!(offered_paths(&offer), [shown]);
    assert_eq!(offer["items"][0]["folder"], json!(false));
    assert_eq!(offer["refused"], json!([]));
    assert_eq!(unasked.status, 400);
    assert!(item.exists());
    assert_eq!(server.nodes().await?.len(), 0);
    Ok(())
}

#[tokio::test]
async fn handoff_declined_forgets_the_batch_and_keeps_the_files() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let item: PathBuf = server.original("one.txt", b"1")?;
    server.hand_over(&[&item])?;
    let id: Value = server.offer().await?["id"].clone();
    let declined: Reply = server.answer("decline", &id).await?;
    let confirmed: Reply = server.answer("confirm", &id).await?;
    assert_eq!((declined.status, confirmed.status), (204, 400));
    assert_eq!(server.offer().await?, Value::Null);
    assert!(item.exists());
    Ok(())
}

#[tokio::test]
async fn handoff_confirmed_with_an_unknown_id_imports_nothing_even_with_paths() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let item: PathBuf = server.original("one.txt", b"1")?;
    let body: Value = json!({ "id": "made-up", "paths": [item.display().to_string()] });
    let reply: Reply = server.post("/api/handoff/confirm", body).await?;
    assert_eq!(reply.status, 400);
    assert!(item.exists());
    Ok(())
}

#[tokio::test]
async fn handoff_waits_while_locked_and_is_offered_after_unlock() -> TestResult {
    let server: Server = Server::start(VaultState::Locked).await?;
    let item: PathBuf = server.original("one.txt", b"1")?;
    server.hand_over(&[&item])?;
    let locked: Reply = server.get("/api/handoff").await?;
    let shown: String = String::from_utf8(locked.body)?;
    server
        .post("/api/unlock", json!({ "password": PASSWORD }))
        .await?;
    let offer: Value = server.offer().await?;
    assert_eq!(locked.status, 423);
    assert!(!shown.contains("one.txt"));
    assert_eq!(offered_paths(&offer), [real(&item)?]);
    Ok(())
}

#[tokio::test]
async fn handoff_question_lets_the_vault_lock_and_keeps_waiting() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let item: PathBuf = server.original("one.txt", b"1")?;
    server.hand_over(&[&item])?;
    let id: Value = server.offer().await?["id"].clone();
    let locked: Reply = server.post("/api/lock", json!({})).await?;
    let confirmed: Reply = server.answer("confirm", &id).await?;
    assert_eq!((locked.status, confirmed.status), (204, 423));
    assert!(server.handoffs.next()?.is_some());
    assert!(item.exists());
    Ok(())
}

#[tokio::test]
async fn handoff_leaves_out_the_vault_what_holds_it_and_what_is_gone() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let item: PathBuf = server.original("one.txt", b"1")?;
    let vault: PathBuf = server.scratch.0.join("vault");
    let inside: PathBuf = vault.join("vault.json");
    let gone: PathBuf = server.scratch.0.join("gone.txt");
    server.hand_over(&[&vault, &server.scratch.0, &inside, &gone, &item])?;
    let offer: Value = server.offer().await?;
    let again: Value = server.offer().await?;
    assert_eq!(offer["refused"].as_array().map(Vec::len), Some(4));
    assert_eq!(offered_paths(&offer), [real(&item)?]);
    assert_eq!(again, offer);
    Ok(())
}

#[tokio::test]
async fn handoff_with_nothing_importable_waits_until_it_is_declined() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    server.hand_over(&[&server.scratch.0])?;
    let offer: Value = server.offer().await?;
    let again: Value = server.offer().await?;
    server.answer("decline", &offer["id"]).await?;
    assert_eq!(offer["items"], json!([]));
    assert_eq!(offer["refused"].as_array().map(Vec::len), Some(1));
    assert_eq!(again, offer);
    assert_eq!(server.offer().await?, Value::Null);
    Ok(())
}

#[tokio::test]
async fn handoff_that_cannot_start_keeps_waiting_and_grants_nothing() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let item: PathBuf = server.original("one.txt", b"1")?;
    server.hand_over(&[&item])?;
    let id: Value = server.offer().await?["id"].clone();
    server.state.0.rekey.reserve()?;
    let during_rekey: Reply = server.answer("confirm", &id).await?;
    server.state.0.rekey.release()?;
    // A cancelled import that has not stopped yet refuses new items.
    server.state.0.importer.mark_running()?;
    server.state.0.importer.cancel()?;
    let reply: Reply = server.answer("confirm", &id).await?;
    let waiting: Option<String> = server.handoffs.next()?.map(|batch| batch.id);
    assert_eq!((during_rekey.status, reply.status), (400, 400));
    assert_eq!(waiting.as_deref(), id.as_str());
    assert!(
        !server
            .grants
            .contains(crate::grants::GrantKind::Import, Path::new(&real(&item)?))?
    );
    assert!(item.exists());
    Ok(())
}

#[tokio::test]
async fn handoff_leaves_out_what_changed_since_the_question_and_adds_the_rest() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let kept: PathBuf = server.original("kept.txt", b"1")?;
    let gone: PathBuf = server.original("gone.txt", b"2")?;
    let replaced: PathBuf = server.original("replaced", b"3")?;
    server.hand_over(&[&kept, &gone, &replaced])?;
    let id: Value = server.offer().await?["id"].clone();
    fs::remove_file(&gone)?;
    fs::remove_file(&replaced)?;
    fs::create_dir(&replaced)?;
    let reply: Value = server.answer("confirm", &id).await?.json()?;
    server.wait_for_import().await?;
    assert_eq!(reply["leftOut"].as_array().map(Vec::len), Some(2));
    assert!(!reply["progress"].is_null());
    assert!(replaced.exists() && !kept.exists());
    assert_eq!(server.nodes().await?.len(), 2);
    Ok(())
}

/// The path shown and agreed to must be the one imported, whatever a link in it points to later.
#[cfg(windows)]
#[tokio::test]
async fn handoff_through_a_link_shows_the_real_path_and_refuses_a_link_moved_since() -> TestResult {
    use crate::handoff::tests::junction;

    let server: Server = Server::start(VaultState::Unlocked).await?;
    let folders: [PathBuf; 2] = ["agreed", "other"].map(|name| server.scratch.0.join(name));
    for folder in &folders {
        fs::create_dir(folder)?;
        fs::write(folder.join("a.txt"), folder.display().to_string())?;
    }
    let link: PathBuf = server.scratch.0.join("link");
    let sent: PathBuf = link.join("a.txt");
    junction(&link, &folders[0])?;
    server.hand_over(&[&sent])?;
    let offer: Value = server.offer().await?;
    fs::remove_dir(&link)?;
    junction(&link, &folders[1])?;
    let reply: Value = server.answer("confirm", &offer["id"]).await?.json()?;
    assert_eq!(offered_paths(&offer), [real(&folders[0].join("a.txt"))?]);
    assert_eq!(
        offer["items"][0]["sentAs"],
        json!(sent.display().to_string())
    );
    assert_eq!(reply["leftOut"].as_array().map(Vec::len), Some(1));
    assert_eq!(reply["progress"], Value::Null);
    assert!(folders.iter().all(|folder| folder.join("a.txt").exists()));
    assert_eq!(server.nodes().await?.len(), 0);
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn handoff_through_a_link_imports_the_real_item() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let real_item: PathBuf = server.original("a.txt", b"1")?;
    let link: PathBuf = server.scratch.0.join("link");
    crate::handoff::tests::junction(&link, &server.scratch.0.join("outside"))?;
    let sent: PathBuf = link.join("a.txt");
    server.add_from_explorer(&[&sent]).await?;
    let sources: Vec<PathBuf> = server
        .state
        .imported_sources()
        .map_err(|error| error.0)?
        .clone();
    assert!(!real_item.exists());
    assert!(sources.contains(&sent));
    named(&server.nodes().await?, "a.txt")?;
    Ok(())
}

#[tokio::test]
async fn page_opened_by_an_entry_that_is_off_says_so() -> TestResult {
    let normal: Server = Server::start(VaultState::Missing).await?;
    let opened_by_entry: Server =
        Server::start_with(VaultState::Missing, true, Platform::Windows).await?;
    let mut marks: Vec<bool> = Vec::new();
    for server in [&normal, &opened_by_entry] {
        let page: String = String::from_utf8(server.get("/").await?.body)?;
        marks.push(page.contains("<html data-menu-off lang=\"en\" data-theme="));
    }
    assert_eq!(marks, [false, true]);
    Ok(())
}
