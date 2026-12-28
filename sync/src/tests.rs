use std::fs;
use std::path::{Path, PathBuf};

use fortress_core::index::Node;
use fortress_core::oplog::{Devices, Role, Standing};
use fortress_core::testing::{FAST_KDF, PASSWORD, ScratchDir, TestResult, import};
use fortress_core::vault::SHARED_KDF;

use super::*;

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

/// The vault of the PC `name`: its own folder and its own device keys.
fn on_pc(scratch: &ScratchDir, name: &str) -> Vault {
    Vault::new(scratch.0.join(name).join("vault"), FAST_KDF)
        .with_devices(scratch.0.join(name).join("devices"))
        .with_device_name(name.to_owned())
}

fn copy_folder(from: &Path, to: &Path) -> TestResult {
    fs::create_dir_all(to)?;
    for item in fs::read_dir(from)? {
        let path: PathBuf = item?.path();
        fs::copy(&path, to.join(path.file_name().ok_or("no name")?))?;
    }
    Ok(())
}

fn copy_into(from: &Path, to: &Path, name: &str) -> TestResult {
    fs::create_dir_all(to)?;
    fs::copy(from.join(name), to.join(name))?;
    Ok(())
}

/// PC "a", which created the vault and holds `notes.txt`, and PC "b", which got the header and
/// a's log and is approved, though it does not know it yet.
fn paired(scratch: &ScratchDir) -> Fallible<(Arc<Vault>, Arc<Vault>)> {
    let a: Vault = on_pc(scratch, "a");
    a.create(PASSWORD)?;
    import(&a, scratch, "notes.txt", b"some notes")?;
    a.upgrade()?;
    let b: Vault = joined(scratch, &a, "b")?;
    a.approve_device(&b.device_id()?)?;
    Ok((Arc::new(a), Arc::new(b)))
}

/// The PC `name`, which got the header and the creator's log of `a`; not approved.
fn joined(scratch: &ScratchDir, a: &Vault, name: &str) -> Fallible<Vault> {
    let vault: Vault = on_pc(scratch, name);
    for folder in ["blobs", "thumbs"] {
        fs::create_dir_all(vault.root().join(folder))?;
    }
    copy_into(a.root(), vault.root(), "vault.json")?;
    let log: String = format!("{}.log", a.device_id()?.as_str());
    copy_into(&a.root().join("log"), &vault.root().join("log"), &log)?;
    vault.unlock(PASSWORD)?;
    vault.rename_this_device(name)?;
    Ok(vault)
}

/// `vault` on this PC's loopback only: no relay, nothing leaves the PC.
async fn local(vault: &Arc<Vault>) -> Fallible<SyncNode> {
    Ok(SyncNode::open(Arc::clone(vault), &Relays::Loopback).await?)
}

fn loopback(node: &SyncNode) -> EndpointAddr {
    node.address()
}

fn names(vault: &Vault) -> Fallible<Vec<String>> {
    let mut names: Vec<String> = vault.nodes()?.into_iter().map(|node| node.name).collect();
    names.sort();
    Ok(names)
}

fn content(vault: &Vault, name: &str) -> Fallible<Vec<u8>> {
    let node: Node = vault
        .nodes()?
        .into_iter()
        .find(|node| node.name == name)
        .ok_or("no such file")?;
    let (mut reader, info) = vault.open_file(&node.id)?;
    Ok(reader.read_range(0, info.size - 1)?)
}

#[tokio::test(flavor = "multi_thread")]
async fn one_sync_brings_both_devices_level_whichever_connects() -> TestResult {
    for creator_connects in [true, false] {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (a, b): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
        // More than one part of 8 MiB.
        let large: Vec<u8> = vec![7; 9 * 1024 * 1024];
        import(&b, &scratch, "large.bin", &large)?;
        let (on_a, on_b): (SyncNode, SyncNode) = (local(&a).await?, local(&b).await?);
        let received: Received = if creator_connects {
            on_a.sync_with(loopback(&on_b)).await?
        } else {
            on_b.sync_with(loopback(&on_a)).await?
        };
        let again: Received = on_a.sync_with(loopback(&on_b)).await?;
        on_a.close().await;
        on_b.close().await;
        assert_eq!((received.files, received.files_left), (1, 0));
        assert_eq!(again, Received::default());
        assert_eq!(names(&a)?, ["large.bin", "notes.txt"]);
        assert_eq!(a.nodes()?, b.nodes()?);
        assert_eq!(content(&a, "large.bin")?, large);
        assert_eq!(content(&b, "notes.txt")?, b"some notes");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_is_not_approved_gets_nothing() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, _): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
    let stranger: Arc<Vault> = Arc::new(joined(&scratch, &a, "stranger")?);
    stranger.create_folder(None, "From the stranger")?;
    let (on_a, on_stranger): (SyncNode, SyncNode) = (local(&a).await?, local(&stranger).await?);
    let asked: Result<Received> = on_stranger.sync_with(loopback(&on_a)).await;
    let called: Result<Received> = on_a.sync_with(loopback(&on_stranger)).await;
    assert!(asked.is_err());
    assert!(called.is_err());
    assert_eq!(names(&a)?, ["notes.txt"]);
    assert_eq!(stranger.missing_blobs()?.len(), 1);
    on_a.close().await;
    on_stranger.close().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_device_is_refused() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, b): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
    let (on_a, on_b): (SyncNode, SyncNode) = (local(&a).await?, local(&b).await?);
    on_b.sync_with(loopback(&on_a)).await?;
    a.remove_device(&b.device_id()?)?;
    a.create_folder(None, "After the removal")?;
    let refused: Result<Received> = on_b.sync_with(loopback(&on_a)).await;
    assert!(refused.is_err());
    assert_eq!(names(&b)?, ["notes.txt"]);
    on_a.close().await;
    on_b.close().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removal_by_an_approved_device_travels_and_the_creator_then_refuses_it() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, b): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
    let c: Arc<Vault> = Arc::new(joined(&scratch, &a, "c")?);
    a.approve_device(&c.device_id()?)?;
    let (on_a, on_b, on_c): (SyncNode, SyncNode, SyncNode) =
        (local(&a).await?, local(&b).await?, local(&c).await?);
    on_c.sync_with(loopback(&on_a)).await?;
    on_b.sync_with(loopback(&on_a)).await?;
    b.remove_device(&c.device_id()?)?;
    on_b.sync_with(loopback(&on_a)).await?;
    let refused: Result<Received> = on_c.sync_with(loopback(&on_a)).await;
    on_a.close().await;
    on_b.close().await;
    on_c.close().await;
    assert!(refused.is_err());
    assert_eq!(a.sync_peers()?, [b.device_id()?]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_the_other_device_lacks_is_left_and_the_others_arrive() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, b): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
    let lost: Node = import(&a, &scratch, "lost.txt", b"lost")?;
    fs::remove_file(a.root().join("blobs").join(lost.id.as_str()))?;
    let (on_a, on_b): (SyncNode, SyncNode) = (local(&a).await?, local(&b).await?);
    let received: Received = on_b.sync_with(loopback(&on_a)).await?;
    on_a.close().await;
    on_b.close().await;
    assert_eq!((received.files, received.files_left), (1, 1));
    assert_eq!(content(&b, "notes.txt")?, b"some notes");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_locked_vault_ends_the_sync_and_the_next_one_goes_on() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, b): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
    let (on_a, on_b): (SyncNode, SyncNode) = (local(&a).await?, local(&b).await?);
    a.lock()?;
    let locked: Result<Received> = on_b.sync_with(loopback(&on_a)).await;
    a.unlock(PASSWORD)?;
    let received: Received = on_b.sync_with(loopback(&on_a)).await?;
    on_a.close().await;
    on_b.close().await;
    assert!(locked.is_err());
    assert_eq!(received.files, 1);
    Ok(())
}

/// The device of `vault` on loopback, speaking the protocol by hand.
async fn by_hand(vault: &Vault) -> Fallible<Endpoint> {
    Ok(Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")?
        .secret_key(SecretKey::from_bytes(&*vault.device_secret()?))
        .alpns(vec![PROTOCOL.to_vec()])
        .bind()
        .await?)
}

fn at(endpoint: &Endpoint) -> EndpointAddr {
    EndpointAddr::new(endpoint.id()).with_ip_addr(endpoint.bound_sockets()[0])
}

/// Accepts one connection and answers each request with what `answer` gives, raw; `false` loses
/// the connection after them.
async fn answer_raw(
    endpoint: Endpoint,
    answer: impl Fn(Request) -> (Vec<u8>, bool),
) -> Result<Connection> {
    let connection: Connection = endpoint.accept().await.context("closed")?.await?;
    while let Ok((mut send, mut receive)) = connection.accept_bi().await {
        let (bytes, stays): (Vec<u8>, bool) = answer(read_request(&mut receive).await?);
        send.write_all(&bytes).await?;
        if stays {
            send.finish()?;
        } else {
            // Long enough for the bytes to arrive first.
            tokio::time::sleep(Duration::from_millis(500)).await;
            connection.close(FINISHED, b"");
        }
    }
    Ok(connection)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_never_answers_ends_the_sync() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, b): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
    let (on_a, silent): (SyncNode, Endpoint) = (local(&a).await?, by_hand(&b).await?);
    let address: EndpointAddr = at(&silent);
    let holding = tokio::spawn(async move {
        let connection: Connection = silent.accept().await.context("closed")?.await?;
        connection.closed().await;
        anyhow::Ok(())
    });
    let ended: Result<Received> =
        tokio::time::timeout(Duration::from_secs(20), on_a.sync_with(address)).await?;
    assert!(ended.is_err());
    // The connection was closed too.
    tokio::time::timeout(Duration::from_secs(10), holding).await???;
    on_a.close().await;
    Ok(())
}

/// A removed device could hold back the news of its removal that way.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_says_wait_for_ever_does_not_hold_the_others_back() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, b): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
    let (on_a, stalling): (SyncNode, Endpoint) = (local(&a).await?, by_hand(&b).await?);
    let address: EndpointAddr = at(&stalling);
    let holding = tokio::spawn(async move {
        let connection: Connection = stalling.accept().await.context("closed")?.await?;
        let (mut send, _receive): (SendStream, RecvStream) = connection.accept_bi().await?;
        while send.write_all(&[wire::WAIT]).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        anyhow::Ok(())
    });
    let ended: Result<Received> =
        tokio::time::timeout(LOGS_LIMIT * 2, on_a.sync_with(address)).await?;
    assert_eq!(said(ended), TOO_SLOW);
    holding.abort();
    on_a.close().await;
    Ok(())
}

/// PC "b" writes its log twice: "a" and "c" each hold another one.
#[tokio::test(flavor = "multi_thread")]
async fn a_log_written_twice_does_not_stop_the_changes_of_the_others() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, b): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
    let c: Arc<Vault> = Arc::new(joined(&scratch, &a, "c")?);
    a.approve_device(&c.device_id()?)?;
    let log: String = format!("{}.log", b.device_id()?.as_str());
    let before: Vec<u8> = fs::read(b.root().join("log").join(&log))?;
    let keys: PathBuf = scratch.0.join("b").join("devices");
    let saved: PathBuf = scratch.0.join("saved");
    copy_folder(&keys, &saved)?;
    b.create_folder(None, "One")?;
    fs::copy(
        b.root().join("log").join(&log),
        a.root().join("log").join(&log),
    )?;
    b.lock()?;
    fs::write(b.root().join("log").join(&log), before)?;
    copy_folder(&saved, &keys)?;
    b.unlock(PASSWORD)?;
    b.create_folder(None, "Other")?;
    fs::copy(
        b.root().join("log").join(&log),
        c.root().join("log").join(&log),
    )?;
    a.create_folder(None, "From a")?;
    for vault in [&a, &c] {
        vault.lock()?;
        vault.unlock(PASSWORD)?;
    }
    let (on_a, on_c): (SyncNode, SyncNode) = (local(&a).await?, local(&c).await?);
    let synced: Received = on_c.sync_with(loopback(&on_a)).await?;
    on_a.close().await;
    on_c.close().await;
    assert_eq!(synced.files, 1);
    assert_eq!(names(&c)?, ["From a", "Other", "notes.txt"]);
    Ok(())
}

#[test]
fn a_name_tells_the_user_no_sentence_and_no_code() {
    assert_eq!(pc_name("PC-DE-JÉRÔME"), "PC-DE-JÉRÔME");
    assert_eq!(pc_name("Type the code, now"), "Typethecodenow");
    for code in [
        "482193",
        "Code 482-193",
        "４８２１９３",
        "①②③④⑤⑥",
        "48_21_93",
    ] {
        assert_eq!(pc_name(code), "Device");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_or_cancelling_stops_a_sync_at_once() -> TestResult {
    for cancelled in [false, true] {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (a, b): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
        let (on_a, silent): (Arc<SyncNode>, Endpoint) =
            (Arc::new(local(&a).await?), by_hand(&b).await?);
        let address: EndpointAddr = at(&silent);
        let syncing = tokio::spawn({
            let on_a: Arc<SyncNode> = Arc::clone(&on_a);
            async move { on_a.sync_with(address).await }
        });
        let connection: Connection = silent.accept().await.ok_or("closed")?.await?;
        let limit: Duration = Duration::from_secs(2);
        if cancelled {
            syncing.abort();
        } else {
            on_a.close().await;
            assert!(tokio::time::timeout(limit, syncing).await??.is_err());
        }
        tokio::time::timeout(limit, connection.closed()).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_node_serves_no_one() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, b): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
    let (on_a, by_b): (SyncNode, Endpoint) = (local(&a).await?, by_hand(&b).await?);
    let connection: Connection = by_b.connect(loopback(&on_a), PROTOCOL).await?;
    let before: bool = ask(&connection, &Request::LogEnds).await?.is_ok();
    drop(on_a);
    let after: Result<Answer> = ask(&connection, &Request::LogEnds).await;
    assert!(before);
    assert!(after.is_err());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_cut_by_a_lost_connection_keeps_what_arrived() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, b): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
    let large: Vec<u8> = vec![7; 1024 * 1024];
    let photo: Node = import(&b, &scratch, "photo.bin", &large)?;
    let (on_a, on_b): (SyncNode, SyncNode) = (local(&a).await?, local(&b).await?);
    // The change arrives, and the file does not: it is moved away meanwhile.
    let blob = b.root().join("blobs").join(photo.id.as_str());
    let away = scratch.0.join("away");
    fs::rename(&blob, &away)?;
    on_a.sync_with(loopback(&on_b)).await?;
    fs::rename(&away, &blob)?;
    on_b.close().await;
    let cut: usize = 300 * 1024;
    let part: Vec<u8> = b.blob_part(&photo.id, 0, cut as u64)?;
    let breaking: Endpoint = by_hand(&b).await?;
    let address: EndpointAddr = at(&breaking);
    let answering = tokio::spawn(answer_raw(breaking, move |request| match request {
        Request::LogEnds => (b"\0[]".to_vec(), true),
        Request::BlobPart { .. } => ([&[0], &part[..]].concat(), false),
        _ => (vec![0], true),
    }));
    let lost: Result<Received> = on_a.sync_with(address).await;
    let received: u64 = a.missing_blobs()?[0].received;
    let halfway: Transfer = on_a.progress().receiving;
    let on_b: SyncNode = local(&b).await?;
    let resumed: Received = on_a.sync_with(loopback(&on_b)).await?;
    let whole: Transfer = on_a.progress().receiving;
    answering.abort();
    on_a.close().await;
    on_b.close().await;
    assert!(lost.is_err());
    assert_eq!(received, cut as u64);
    assert_eq!(halfway.bytes_total - halfway.bytes_left, cut as u64);
    assert_eq!(
        (whole.bytes_total, whole.bytes_left),
        (halfway.bytes_total, 0)
    );
    assert_eq!(resumed.files, 1);
    assert_eq!(content(&a, "photo.bin")?, large);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_receives_files_reports_them_then_their_end() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, b): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
    let missing: MissingBlob = b.missing_blobs()?.pop().ok_or("nothing missing")?;
    let (on_b, sending): (SyncNode, Endpoint) = (local(&b).await?, by_hand(&a).await?);
    let address: EndpointAddr = at(&sending);
    let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
    let answering = tokio::spawn(answer_raw(sending, move |request| match request {
        Request::LogEnds => (b"\0[]".to_vec(), true),
        Request::BlobPart { .. } => (vec![1], true),
        Request::Receiving { transfer } => (vec![0], tell.send(transfer).is_ok()),
        _ => (vec![0], true),
    }));
    on_b.sync_with(address).await?;
    let reports: (Option<Transfer>, Option<Transfer>) = (told.recv().await, told.recv().await);
    answering.abort();
    on_b.close().await;
    let first: Transfer = Transfer {
        files_left: 1,
        bytes_total: missing.total,
        bytes_left: missing.total,
    };
    assert_eq!(reports, (Some(first), Some(Transfer::default())));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn files_arrive_from_a_device_that_knows_no_reports() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, b): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
    let id: NodeId = b.missing_blobs()?.pop().ok_or("nothing missing")?.id;
    let part: Vec<u8> = a.blob_part(&id, 0, u64::MAX)?;
    let (on_b, older): (SyncNode, Endpoint) = (local(&b).await?, by_hand(&a).await?);
    let address: EndpointAddr = at(&older);
    let answering = tokio::spawn(answer_raw(older, move |request| match request {
        Request::LogEnds => (b"\0[]".to_vec(), true),
        Request::BlobPart { .. } => ([&[0], &part[..]].concat(), true),
        // An older Fortress ends the stream without an answer.
        Request::Receiving { .. } => (Vec::new(), true),
        _ => (vec![0], true),
    }));
    let received: Received = on_b.sync_with(address).await?;
    answering.abort();
    on_b.close().await;
    assert_eq!(received.files, 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_device_waits_for_is_known_until_it_leaves() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, b): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
    let (on_a, by_b): (SyncNode, Endpoint) = (local(&a).await?, by_hand(&b).await?);
    let connection: Connection = by_b.connect(loopback(&on_a), PROTOCOL).await?;
    let transfer: Transfer = Transfer {
        files_left: 3,
        bytes_total: 100,
        bytes_left: 101,
    };
    ask(&connection, &Request::Receiving { transfer }).await??;
    let during: HashMap<DeviceId, Transfer> = on_a.progress().sending;
    connection.close(FINISHED, b"");
    let forgotten = async {
        while !on_a.progress().sending.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let left = tokio::time::timeout(Duration::from_secs(10), forgotten).await;
    on_a.close().await;
    let no_more_than_all: Transfer = Transfer {
        bytes_left: 100,
        ..transfer
    };
    assert_eq!(during, HashMap::from([(b.device_id()?, no_more_than_all)]));
    assert!(left.is_ok());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_refusal_is_cut_and_cleaned() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, b): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
    let (on_a, rude): (SyncNode, Endpoint) = (local(&a).await?, by_hand(&b).await?);
    let address: EndpointAddr = at(&rude);
    let long: Vec<u8> = [&[1], "no\n".repeat(300).as_bytes()].concat();
    let answering = tokio::spawn(answer_raw(rude, move |_| (long.clone(), true)));
    let refused: String = match on_a.sync_with(address).await {
        Err(error) => error.to_string(),
        Ok(received) => format!("{received:?}"),
    };
    answering.abort();
    on_a.close().await;
    assert_eq!(refused, "no ".repeat(100));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_has_few_connections_and_malformed_requests_get_nothing() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, b): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
    let (on_a, by_b): (SyncNode, Endpoint) = (local(&a).await?, by_hand(&b).await?);
    let mut open: Vec<Connection> = Vec::new();
    for _ in 0..MOST_PER_DEVICE {
        let connection: Connection = by_b.connect(loopback(&on_a), PROTOCOL).await?;
        assert!(ask(&connection, &Request::LogEnds).await?.is_ok());
        open.push(connection);
    }
    let extra: Connection = by_b.connect(loopback(&on_a), PROTOCOL).await?;
    let refused: Result<Answer> = ask(&extra, &Request::LogEnds).await;
    for bytes in [b"not json".to_vec(), vec![b' '; 5000]] {
        let (mut send, mut receive) = open[0].open_bi().await?;
        send.write_all(&bytes).await?;
        send.finish()?;
        let answer = receive.read_to_end(100).await;
        assert!(answer.is_err() || answer.is_ok_and(|bytes| bytes.is_empty()));
    }
    // The connection still serves sound requests.
    assert!(ask(&open[0], &Request::LogEnds).await?.is_ok());
    assert!(refused.is_err());
    on_a.close().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn two_devices_that_connect_to_each_other_at_once_end_level() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, b): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
    import(&b, &scratch, "photo.txt", b"from b")?;
    let (on_a, on_b): (SyncNode, SyncNode) = (local(&a).await?, local(&b).await?);
    let (first, second) = tokio::join!(
        on_a.sync_with(loopback(&on_b)),
        on_b.sync_with(loopback(&on_a))
    );
    first?;
    second?;
    on_a.close().await;
    on_b.close().await;
    assert_eq!(names(&a)?, ["notes.txt", "photo.txt"]);
    assert_eq!(a.nodes()?, b.nodes()?);
    assert_eq!((a.missing_blobs()?, b.missing_blobs()?), (vec![], vec![]));
    Ok(())
}

/// The creator "a" on the network, and a code it gave.
async fn inviting(scratch: &ScratchDir) -> Fallible<(Arc<Vault>, SyncNode, String)> {
    let (a, _): (Arc<Vault>, Arc<Vault>) = paired(scratch)?;
    let on_a: SyncNode = local(&a).await?;
    let code: String = on_a.invite(Role::Viewer).await?;
    Ok((a, on_a, code))
}

/// Joins at `root` as the app does.
async fn finish(joining: Joining, root: &Path, devices: &Devices) -> Result<EndpointAddr> {
    let arrived: Arrived = joining.receive().await?;
    arrived.write(root, devices)?;
    let host: EndpointAddr = arrived.host().clone();
    arrived.keep();
    Ok(host)
}

fn said<T>(result: Result<T>) -> String {
    result.map_or_else(|error| error.to_string(), |_| "done".to_owned())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_joins_once_the_user_confirmed_the_number_then_syncs() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, on_a, code): (Arc<Vault>, SyncNode, String) = inviting(&scratch).await?;
    let waiting: bool = matches!(on_a.pairing(), Pairing::Waiting { .. });
    let joining: Joining = Joining::start(&code, &Relays::Loopback, "New device").await?;
    let asked: Pairing = on_a.pairing();
    let number: Number = joining.number.clone();
    let devices_before: usize = a.known_devices()?.len();
    let root = scratch.0.join("new-vault");
    let keys = scratch.0.join("new-keys");
    let finishing = tokio::spawn({
        let (root, keys) = (root.clone(), keys.clone());
        async move { finish(joining, &root, &Devices::new(keys)).await }
    });
    // Longer than a device may stay quiet: it is told to wait.
    tokio::time::sleep(Duration::from_secs(4)).await;
    let nothing_yet: bool = !root.exists() && a.known_devices()?.len() == devices_before;
    let other_number: bool = on_a.enter_number("000 00x").is_err();
    // As the user types it, without the space.
    on_a.enter_number(&number.replace(' ', ""))?;
    let host: EndpointAddr = finishing.await??;
    let joined: Arc<Vault> = Arc::new(Vault::new(root, FAST_KDF).with_devices(keys));
    joined.unlock(PASSWORD)?;
    let on_joined: SyncNode = local(&joined).await?;
    let received: Received = on_joined.sync_with(host).await?;
    let (theirs, ours): (Progress, Progress) = (on_joined.progress(), on_a.progress());
    let ended: Pairing = on_a.pairing();
    on_joined.close().await;
    on_a.close().await;
    assert_eq!(
        ended,
        Pairing::Added {
            name: "Newdevice".to_owned()
        }
    );
    assert!(theirs.arrivals > 0);
    assert_eq!((theirs.receiving.files_left, theirs.fetching), (0, 0));
    assert!(ours.sending.is_empty());
    assert_eq!((theirs.last_syncs.len(), ours.last_syncs.len()), (1, 1));
    assert!(waiting && nothing_yet && other_number);
    assert_eq!(
        asked,
        Pairing::Asking {
            name: "Newdevice".to_owned()
        }
    );
    assert_eq!(received.files, 1);
    assert_eq!(content(&joined, "notes.txt")?, b"some notes");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_the_user_declines_gets_nothing() -> TestResult {
    for cancelled in [false, true] {
        let scratch: ScratchDir = ScratchDir::new()?;
        let (a, on_a, code): (Arc<Vault>, SyncNode, String) = inviting(&scratch).await?;
        let before: usize = a.known_devices()?.len();
        let joining: Joining = Joining::start(&code, &Relays::Loopback, "New device").await?;
        if cancelled {
            on_a.cancel_pairing();
        } else {
            on_a.decline_pairing()?;
        }
        let root = scratch.0.join("new-vault");
        let refused: Result<EndpointAddr> =
            finish(joining, &root, &Devices::new(scratch.0.join("new-keys"))).await;
        on_a.close().await;
        assert!(refused.is_err());
        assert!(!root.exists());
        assert_eq!(a.known_devices()?.len(), before);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_leaves_before_the_answer_can_no_longer_be_let_in() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, on_a, code): (Arc<Vault>, SyncNode, String) = inviting(&scratch).await?;
    let before: usize = a.known_devices()?.len();
    let joining: Joining = Joining::start(&code, &Relays::Loopback, "New device").await?;
    let number: Number = joining.number.clone();
    let leaving = tokio::spawn(async move {
        finish(
            joining,
            Path::new("never made"),
            &Devices::new("never".into()),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    leaving.abort();
    let mut state: Pairing = on_a.pairing();
    for _ in 0..50 {
        if !matches!(state, Pairing::Asking { .. }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        state = on_a.pairing();
    }
    let answered: Result<()> = on_a.enter_number(&number);
    on_a.close().await;
    assert!(matches!(state, Pairing::Failed { .. }), "{state:?}");
    assert!(answered.is_err());
    assert_eq!(a.known_devices()?.len(), before);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_is_found_where_it_was_said_to_be() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, b): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
    let (on_a, on_b): (SyncNode, SyncNode) = (local(&a).await?, local(&b).await?);
    on_b.remember(on_a.address())?;
    let received: Received = on_b.sync_device(&a.device_id()?).await?;
    on_a.close().await;
    on_b.close().await;
    assert_eq!(received.files, 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_code_works_once_and_a_wrong_or_replaced_one_never() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (_a, on_a, replaced): (Arc<Vault>, SyncNode, String) = inviting(&scratch).await?;
    let code: String = on_a.invite(Role::Viewer).await?;
    let old: String = said(Joining::start(&replaced, &Relays::Loopback, "Old code").await);
    let still_waiting: bool = matches!(on_a.pairing(), Pairing::Waiting { .. });
    let _first: Joining = Joining::start(&code, &Relays::Loopback, "First").await?;
    let second: String = said(Joining::start(&code, &Relays::Loopback, "Second").await);
    let asking: Pairing = on_a.pairing();
    on_a.close().await;
    assert!(still_waiting);
    assert!(old.contains("no longer valid"), "{old}");
    assert!(second.contains("no longer valid"), "{second}");
    assert!(matches!(asking, Pairing::Asking { name, .. } if name == "First"));
    Ok(())
}

async fn pairing_of(node: &SyncNode, done: impl Fn(&Pairing) -> bool) -> Pairing {
    let mut state: Pairing = node.pairing();
    for _ in 0..100 {
        if done(&state) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        state = node.pairing();
    }
    state
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_could_not_write_its_vault_is_taken_out_again() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, on_a, code): (Arc<Vault>, SyncNode, String) = inviting(&scratch).await?;
    let peers: usize = a.sync_peers()?.len();
    let joining: Joining = Joining::start(&code, &Relays::Loopback, "New device").await?;
    on_a.enter_number(&joining.number)?;
    let arrived: Arrived = joining.receive().await?;
    let approved: usize = a.sync_peers()?.len();
    drop(arrived);
    let ended: Pairing = pairing_of(&on_a, |state| matches!(state, Pairing::Failed { .. })).await;
    on_a.close().await;
    assert_eq!(approved, peers + 1);
    assert!(matches!(ended, Pairing::Failed { .. }), "{ended:?}");
    assert_eq!(a.sync_peers()?.len(), peers);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn silent_guests_are_sent_away_and_the_code_still_works() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (_a, on_a, code): (Arc<Vault>, SyncNode, String) = inviting(&scratch).await?;
    let stranger: Endpoint = Relays::Loopback.builder()?.bind().await?;
    let mut silent: Vec<Connection> = Vec::new();
    for _ in 0..pairing::MOST_GUESTS {
        silent.push(
            stranger
                .connect(on_a.address(), Kind::Vault.protocol())
                .await?,
        );
    }
    for connection in &silent {
        tokio::time::timeout(Duration::from_secs(10), connection.closed()).await?;
    }
    let joining: Result<Joining> = Joining::start(&code, &Relays::Loopback, "New device").await;
    on_a.close().await;
    assert!(joining.is_ok(), "{}", said(joining));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_creator_gives_codes() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (_, b): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
    let on_b: SyncNode = local(&b).await?;
    let refused: Result<String> = on_b.invite(Role::Viewer).await;
    on_b.close().await;
    assert!(refused.is_err());
    assert_eq!(on_b.pairing(), Pairing::Idle);
    Ok(())
}

#[test]
fn a_relay_of_ones_own_must_be_an_https_address() {
    let mode = |address: &str| Relays::Own(address.to_owned()).mode();
    assert!(matches!(
        mode("https://relay.example.org"),
        Ok(RelayMode::Custom(_))
    ));
    assert!(mode("http://relay.example.org").is_err());
    assert!(mode("relay").is_err());
    assert!(matches!(Relays::Public.mode(), Ok(RelayMode::Default)));
}

#[tokio::test]
async fn changes_are_exchanged_again_when_told_and_every_so_often() -> TestResult {
    let (tell, mut again) = watch::channel(());
    let early: Duration = EXCHANGE_EVERY / 4;
    let told = async {
        tokio::time::sleep(early).await;
        tell.send_replace(());
    };
    let start: Instant = Instant::now();
    tokio::join!(next_exchange(&mut again), told);
    let when_told: Duration = start.elapsed();
    // While the last exchange went on, so before the next wait.
    tell.send_replace(());
    let start: Instant = Instant::now();
    next_exchange(&mut again).await;
    let told_early: Duration = start.elapsed();
    let start: Instant = Instant::now();
    next_exchange(&mut again).await;
    let untold: Duration = start.elapsed();
    assert!(
        when_told >= early && when_told < EXCHANGE_EVERY,
        "{when_told:?}"
    );
    assert!(told_early < early, "{told_early:?}");
    assert!(untold >= EXCHANGE_EVERY, "{untold:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_go_on_being_exchanged_while_a_file_does_not_arrive() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, b): (Arc<Vault>, Arc<Vault>) = paired(&scratch)?;
    let (on_b, slow): (SyncNode, Endpoint) = (local(&b).await?, by_hand(&a).await?);
    let address: EndpointAddr = at(&slow);
    let (tell, mut asked) = tokio::sync::mpsc::unbounded_channel();
    let serving = tokio::spawn(async move {
        let connection: Connection = slow.accept().await.context("closed")?.await?;
        let mut held = Vec::new();
        while let Ok((mut send, mut receive)) = connection.accept_bi().await {
            let request: Request = read_request(&mut receive).await?;
            let is_file: bool = matches!(request, Request::BlobPart { .. });
            if is_file {
                held.push(send);
            } else {
                send.write_all(b"\0[]").await?;
                send.finish()?;
            }
            tell.send(is_file)?;
        }
        anyhow::Ok(())
    });
    let syncing = tokio::spawn(async move { on_b.sync_with(address).await });
    let exchanged_after = async {
        while asked.recv().await != Some(true) {}
        while asked.recv().await != Some(false) {}
    };
    let exchanged = tokio::time::timeout(EXCHANGE_EVERY * 3, exchanged_after).await;
    let still_syncing: bool = !syncing.is_finished();
    syncing.abort();
    serving.abort();
    assert!(exchanged.is_ok());
    assert!(still_syncing);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_code_past_its_life_lets_no_one_in() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, on_a, code): (Arc<Vault>, SyncNode, String) = inviting(&scratch).await?;
    let before: usize = a.known_devices()?.len();
    let adding_in_time: bool = on_a.is_adding();
    on_a.expire_code();
    let adding_late: bool = on_a.is_adding();
    let unused: (bool, Pairing) = (on_a.holds_code(), on_a.pairing());
    let late: Result<Joining> = Joining::start(&code, &Relays::Loopback, "Late").await;
    let code: String = on_a.invite(Role::Viewer).await?;
    let joining: Joining = Joining::start(&code, &Relays::Loopback, "Slow user").await?;
    on_a.expire_code();
    let answered: Result<()> = on_a.enter_number(&joining.number);
    drop(joining);
    on_a.close().await;
    assert_eq!((adding_in_time, adding_late), (true, false));
    assert_eq!(unused, (false, Pairing::Idle));
    assert!(late.is_err());
    assert!(answered.is_err());
    assert_eq!(a.known_devices()?.len(), before);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_code_is_announced_until_a_device_used_it() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (_a, on_a, code): (Arc<Vault>, SyncNode, String) = inviting(&scratch).await?;
    let announced: Arc<()> = Arc::default();
    on_a.keep_announced(Box::new(Arc::clone(&announced)));
    let waiting: usize = Arc::strong_count(&announced);
    let _joining: Joining = Joining::start(&code, &Relays::Loopback, "New device").await?;
    let used: usize = Arc::strong_count(&announced);
    on_a.keep_announced(Box::new(Arc::clone(&announced)));
    let late: usize = Arc::strong_count(&announced);
    on_a.close().await;
    assert_eq!((waiting, used, late), (2, 1, 1));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_before_the_new_pc_confirmed_removes_it_again() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, on_a, code): (Arc<Vault>, SyncNode, String) = inviting(&scratch).await?;
    let joining: Joining = Joining::start(&code, &Relays::Loopback, "New device").await?;
    on_a.enter_number(&joining.number.clone())?;
    let arrived: Arrived = joining.receive().await?;
    on_a.cancel_pairing();
    tokio::time::timeout(Duration::from_secs(10), arrived.closed()).await?;
    let devices: Devices = Devices::new(scratch.0.join("late devices"));
    let written: bool = arrived.write(&scratch.0.join("late"), &devices).is_ok();
    let removed = async {
        while !a
            .known_devices()?
            .iter()
            .any(|device| device.standing == Standing::Removed)
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok::<(), VaultError>(())
    };
    tokio::time::timeout(Duration::from_secs(10), removed).await??;
    on_a.close().await;
    assert!(!written);
    assert!(!scratch.0.join("late").exists());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn three_wrong_numbers_turn_the_device_away() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (a, on_a, code): (Arc<Vault>, SyncNode, String) = inviting(&scratch).await?;
    let before: usize = a.known_devices()?.len();
    let joining: Joining = Joining::start(&code, &Relays::Loopback, "New device").await?;
    let number: Number = joining.number.clone();
    for _ in 0..3 {
        assert!(on_a.enter_number("12345").is_err());
    }
    let late: Result<()> = on_a.enter_number(&number);
    let refused: Result<Arrived> = joining.receive().await;
    let ended: Pairing = on_a.pairing();
    on_a.close().await;
    assert!(late.is_err() && refused.is_err());
    assert!(matches!(ended, Pairing::Failed { .. }), "{ended:?}");
    assert_eq!(a.known_devices()?.len(), before);
    Ok(())
}

const FOLDER_SECRET: &str = "a secret of this copy alone";

/// The copy of a shared folder of the person `name`.
fn folder_of(scratch: &ScratchDir, name: &str) -> Vault {
    Vault::new(scratch.0.join(name).join("folder"), SHARED_KDF)
        .with_devices(scratch.0.join(name).join("devices"))
        .with_device_name(name.to_owned())
}

/// The folder "Trip" of "ana", who holds `plan.txt` there, on the network.
async fn anas_folder(scratch: &ScratchDir) -> Fallible<(Arc<Vault>, SyncNode)> {
    let ana: Vault = folder_of(scratch, "ana");
    ana.create_shared(
        fortress_core::oplog::VaultId::generate()?,
        FOLDER_SECRET,
        "Trip",
    )?;
    ana.unlock(FOLDER_SECRET)?;
    import(&ana, scratch, "plan.txt", b"the plan")?;
    let ana: Arc<Vault> = Arc::new(ana);
    let node: SyncNode = local(&ana).await?;
    Ok((ana, node))
}

/// `name` joins with a code of `host` that gives `role`, and syncs once.
async fn joins_folder(
    scratch: &ScratchDir,
    host: &SyncNode,
    name: &str,
    role: Role,
) -> Fallible<(Arc<Vault>, SyncNode)> {
    let code: String = host.invite(role).await?;
    let joining: Joining = Joining::start(&code, &Relays::Loopback, name).await?;
    host.enter_number(&joining.number)?;
    let arrived: Arrived = joining.receive().await?;
    let vault: Vault = folder_of(scratch, name);
    fs::create_dir_all(scratch.0.join(name))?;
    let devices: Devices = Devices::new(scratch.0.join(name).join("devices"));
    arrived.write_folder(vault.root(), &devices, FOLDER_SECRET)?;
    let address: EndpointAddr = arrived.host().clone();
    arrived.keep();
    vault.unlock(FOLDER_SECRET)?;
    vault.rename_this_device(name)?;
    let vault: Arc<Vault> = Arc::new(vault);
    let node: SyncNode = local(&vault).await?;
    node.sync_with(address).await?;
    Ok((vault, node))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_is_shared_by_a_code_and_its_digits() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (ana, on_ana): (Arc<Vault>, SyncNode) = anas_folder(&scratch).await?;
    let (bo, on_bo): (Arc<Vault>, SyncNode) =
        joins_folder(&scratch, &on_ana, "bo", Role::Editor).await?;
    assert_eq!(content(&bo, "plan.txt")?, b"the plan");
    import(&bo, &scratch, "photo.txt", b"a photo")?;
    on_bo.sync_with(loopback(&on_ana)).await?;
    assert_eq!(content(&ana, "photo.txt")?, b"a photo");
    assert_eq!(bo.shared_folder()?.role, Some(Role::Editor));
    // An editor lets no one in.
    assert_eq!(
        said(on_bo.invite(Role::Viewer).await),
        "Only an owner of the folder can invite people."
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn someone_removed_from_a_folder_is_refused_and_the_others_get_its_new_key() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (ana, on_ana): (Arc<Vault>, SyncNode) = anas_folder(&scratch).await?;
    let (bo, on_bo): (Arc<Vault>, SyncNode) =
        joins_folder(&scratch, &on_ana, "bo", Role::Viewer).await?;
    let (cy, on_cy): (Arc<Vault>, SyncNode) =
        joins_folder(&scratch, &on_ana, "cy", Role::Editor).await?;
    ana.remove_member(&cy.device_id()?)?;
    import(&ana, &scratch, "secret.txt", b"for bo")?;
    assert!(on_cy.sync_with(loopback(&on_ana)).await.is_err());
    on_bo.sync_with(loopback(&on_ana)).await?;
    assert_eq!(content(&bo, "secret.txt")?, b"for bo");
    assert_eq!(names(&cy)?, ["plan.txt"]);
    Ok(())
}

/// A code of a folder never leads into a vault, nor the other way round.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_and_a_vault_never_take_the_code_of_the_other() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (_ana, on_ana): (Arc<Vault>, SyncNode) = anas_folder(&scratch).await?;
    let code: String = on_ana.invite(Role::Viewer).await?;
    assert_eq!(kind_of(&code), Some(Kind::Folder));
    let digits: &str = code.split_once('-').ok_or("no prefix")?.1;
    let disguised: String = format!("fortress1-{digits}");
    assert!(
        Joining::start(&disguised, &Relays::Loopback, "bo")
            .await
            .is_err()
    );
    let joining: Joining = Joining::start(&code, &Relays::Loopback, "bo").await?;
    on_ana.enter_number(&joining.number)?;
    let arrived: Arrived = joining.receive().await?;
    let devices: Devices = Devices::new(scratch.0.join("devices"));
    assert!(arrived.folder().is_some());
    assert!(arrived.write(&scratch.0.join("vault"), &devices).is_err());
    Ok(())
}

/// Someone removed while their turn to give changes had not come gets no turn.
#[tokio::test(flavor = "multi_thread")]
async fn someone_removed_during_the_wait_for_their_changes_is_refused() -> TestResult {
    let scratch: ScratchDir = ScratchDir::new()?;
    let (ana, on_ana): (Arc<Vault>, SyncNode) = anas_folder(&scratch).await?;
    let (bo, on_bo): (Arc<Vault>, SyncNode) =
        joins_folder(&scratch, &on_ana, "bo", Role::Editor).await?;
    let busy: tokio::sync::MutexGuard<'_, ()> = on_ana.shared.fetching_logs.lock().await;
    let syncing = on_ana.sync_with(loopback(&on_bo));
    let removing = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let removed: Result<(), VaultError> = ana.remove_member(&bo.device_id()?);
        drop(busy);
        removed
    };
    let (synced, removed): (Result<Received>, Result<(), VaultError>) =
        tokio::join!(syncing, removing);
    removed?;
    assert!(synced.is_err());
    Ok(())
}
