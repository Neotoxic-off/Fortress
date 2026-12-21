//! Items sent from Explorer: the menu setting, and the question before anything is imported.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Call, Fallible, Reply, Server, VaultState};
use crate::index::Node;
use crate::vault::tests::{PASSWORD, TestResult};

impl Server {
    /// What the watcher does once a selection is complete.
    fn hand_over(&self, items: &[&Path]) -> TestResult {
        let items = items.iter().map(|item| item.display().to_string());
        let start = Instant::now();
        self.handoffs.gather(items.collect(), start)?;
        let quiet = start + Duration::from_secs(1);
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
        let offer = self.offer().await?;
        let reply = self.answer("confirm", &offer["id"]).await?;
        if reply.status != 200 {
            return Err(format!("confirm answered {}", reply.status).into());
        }
        self.wait_for_import().await
    }
}

fn named<'a>(nodes: &'a [Node], name: &str) -> Fallible<&'a Node> {
    nodes
        .iter()
        .find(|node| node.name == name)
        .ok_or_else(|| format!("{name} is not in the vault").into())
}

#[tokio::test]
async fn explorer_menu_is_off_until_turned_on_and_off_again() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let path = "/api/explorer-menu";
    let before: Value = server.get(path).await?.json()?;
    server.put(path, json!({ "enabled": true })).await?;
    let on: Value = server.get(path).await?.json()?;
    let keys_on = server.registry.keys()?.len();
    let off = server.put(path, json!({ "enabled": false })).await?;
    assert_eq!(before, json!({ "enabled": false }));
    assert_eq!((on, keys_on), (json!({ "enabled": true }), 2));
    assert_eq!(off.json::<Value>()?, json!({ "enabled": false }));
    assert_eq!(server.registry.keys()?.len(), 0);
    Ok(())
}

#[tokio::test]
async fn explorer_menu_and_handoff_without_a_cookie_are_unauthorized() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let mut statuses = Vec::new();
    for (method, path) in [
        ("PUT", "/api/explorer-menu"),
        ("GET", "/api/handoff"),
        ("POST", "/api/handoff/confirm"),
        ("POST", "/api/handoff/decline"),
    ] {
        let call = Call {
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
    let server = Server::start(VaultState::Unlocked).await?;
    let one = server.original("one.txt", b"1")?;
    let two = server.original("it's two.txt", b"2")?;
    server.add_from_explorer(&[&one, &two]).await?;
    let recorded = server
        .state
        .imported_sources()
        .map_err(|error| error.0)?
        .clone();
    let nodes = server.nodes().await?;
    let unsorted = named(&nodes, "Unsorted")?;
    let inside = Some(&unsorted.id);
    assert_eq!(unsorted.parent, None);
    assert_eq!(named(&nodes, "one.txt")?.parent.as_ref(), inside);
    assert_eq!(named(&nodes, "it's two.txt")?.parent.as_ref(), inside);
    assert!(!one.exists() && !two.exists());
    assert_eq!(recorded, [one, two]);
    assert_eq!(server.offer().await?, Value::Null);
    Ok(())
}

#[tokio::test]
async fn handoff_reuses_the_unsorted_folder() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    for name in ["one.txt", "two.txt"] {
        let item = server.original(name, name.as_bytes())?;
        server.add_from_explorer(&[&item]).await?;
    }
    assert_eq!(server.nodes().await?.len(), 3);
    Ok(())
}

#[tokio::test]
async fn handoff_with_unsorted_in_the_trash_makes_a_new_one() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let one = server.original("one.txt", b"1")?;
    server.add_from_explorer(&[&one]).await?;
    let nodes = server.nodes().await?;
    let trashed = named(&nodes, "Unsorted")?;
    server.trash(trashed).await?;
    let two = server.original("two.txt", b"2")?;
    server.add_from_explorer(&[&two]).await?;
    let nodes = server.nodes().await?;
    let parent = named(&nodes, "two.txt")?.parent.as_ref();
    assert!(parent.is_some() && parent != Some(&trashed.id));
    Ok(())
}

#[tokio::test]
async fn handoff_offers_the_paths_and_touches_nothing_before_an_answer() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let item = server.original("one.txt", b"1")?;
    server.hand_over(&[&item])?;
    let offer = server.offer().await?;
    let unasked = server.import(&item).await?;
    assert_eq!(offer["paths"], json!([item.display().to_string()]));
    assert_eq!(offer["refused"], json!([]));
    assert_eq!(unasked.status, 400);
    assert!(item.exists());
    assert_eq!(server.nodes().await?.len(), 0);
    Ok(())
}

#[tokio::test]
async fn handoff_declined_forgets_the_batch_and_keeps_the_files() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let item = server.original("one.txt", b"1")?;
    server.hand_over(&[&item])?;
    let id = server.offer().await?["id"].clone();
    let declined = server.answer("decline", &id).await?;
    let confirmed = server.answer("confirm", &id).await?;
    assert_eq!((declined.status, confirmed.status), (204, 400));
    assert_eq!(server.offer().await?, Value::Null);
    assert!(item.exists());
    Ok(())
}

#[tokio::test]
async fn handoff_confirmed_with_an_unknown_id_imports_nothing_even_with_paths() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let item = server.original("one.txt", b"1")?;
    let body = json!({ "id": "made-up", "paths": [item.display().to_string()] });
    let reply = server.post("/api/handoff/confirm", body).await?;
    assert_eq!(reply.status, 400);
    assert!(item.exists());
    Ok(())
}

#[tokio::test]
async fn handoff_waits_while_locked_and_is_offered_after_unlock() -> TestResult {
    let server = Server::start(VaultState::Locked).await?;
    let item = server.original("one.txt", b"1")?;
    server.hand_over(&[&item])?;
    let locked = server.get("/api/handoff").await?;
    let shown = String::from_utf8(locked.body)?;
    server
        .post("/api/unlock", json!({ "password": PASSWORD }))
        .await?;
    let offer = server.offer().await?;
    assert_eq!(locked.status, 423);
    assert!(!shown.contains("one.txt"));
    assert_eq!(offer["paths"], json!([item.display().to_string()]));
    Ok(())
}

#[tokio::test]
async fn handoff_question_lets_the_vault_lock_and_keeps_waiting() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let item = server.original("one.txt", b"1")?;
    server.hand_over(&[&item])?;
    let id = server.offer().await?["id"].clone();
    let locked = server.post("/api/lock", json!({})).await?;
    let confirmed = server.answer("confirm", &id).await?;
    assert_eq!((locked.status, confirmed.status), (204, 423));
    assert!(server.handoffs.next()?.is_some());
    assert!(item.exists());
    Ok(())
}

#[tokio::test]
async fn handoff_leaves_out_the_vault_what_holds_it_and_what_is_gone() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let item = server.original("one.txt", b"1")?;
    let vault = server.scratch.0.join("vault");
    let inside = vault.join("vault.json");
    let gone = server.scratch.0.join("gone.txt");
    server.hand_over(&[&vault, &server.scratch.0, &inside, &gone, &item])?;
    let offer = server.offer().await?;
    let again = server.offer().await?;
    assert_eq!(offer["refused"].as_array().map(Vec::len), Some(4));
    assert_eq!(offer["paths"], json!([item.display().to_string()]));
    assert_eq!(again["refused"], json!([]));
    Ok(())
}

#[tokio::test]
async fn handoff_with_nothing_importable_is_reported_once_and_dropped() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    server.hand_over(&[&server.scratch.0])?;
    let offer = server.offer().await?;
    assert_eq!(offer["paths"], json!([]));
    assert_eq!(offer["refused"].as_array().map(Vec::len), Some(1));
    assert_eq!(server.offer().await?, Value::Null);
    Ok(())
}

#[tokio::test]
async fn handoff_that_cannot_start_keeps_waiting_and_grants_nothing() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let item = server.original("one.txt", b"1")?;
    server.hand_over(&[&item])?;
    let id = server.offer().await?["id"].clone();
    server.state.0.rekey.reserve()?;
    let during_rekey = server.answer("confirm", &id).await?;
    server.state.0.rekey.release()?;
    // A cancelled import that has not stopped yet refuses new items.
    server.state.0.importer.mark_running()?;
    server.state.0.importer.cancel()?;
    let reply = server.answer("confirm", &id).await?;
    let waiting = server.handoffs.next()?.map(|batch| batch.id);
    assert_eq!((during_rekey.status, reply.status), (400, 400));
    assert_eq!(waiting.as_deref(), id.as_str());
    assert!(
        !server
            .grants
            .contains(crate::grants::GrantKind::Import, &item)?
    );
    assert!(item.exists());
    Ok(())
}
