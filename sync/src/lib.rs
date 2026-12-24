//! Peer-to-peer sync of an open vault: each device is reached by the key that signs its log, over
//! an encrypted QUIC connection (iroh), directly or through a relay that only sees encrypted
//! bytes. The device that connects leads: it fetches what the other has, then asks it to do the
//! same. The vault checks all that arrives (`fortress_core::vault`).

mod wire;

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use fortress_core::index::NodeId;
use fortress_core::journal;
use fortress_core::oplog::{DeviceId, Head};
use fortress_core::vault::{LogEnd, MissingBlob, Vault, VaultError};
use iroh::dns::DnsResolver;
use iroh::endpoint::{
    Builder, Connection, Incoming, QuicTransportConfig, RecvStream, RelayMode, SendStream, VarInt,
    presets,
};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayUrl, SecretKey};
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;

use wire::{
    Answer, Refused, Reply, Request, WireEnd, ask, ask_for, printable, read_request, write_answer,
};

const PROTOCOL: &[u8] = b"fortress/sync/1";
/// Requests one device may have waiting here at once.
const MOST_STREAMS: u32 = 8;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// For a device that connects to prove its key.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
/// Connections served at once, and those of one device: it may connect again before the end of
/// its last connection was noticed.
const MOST_CONNECTIONS: usize = 16;
const MOST_PER_DEVICE: usize = 2;
/// Bytes of a file kept at once as they arrive: what a lost connection makes this device fetch
/// again.
const KEPT_BYTES: usize = 256 * 1024;
const JOURNAL_CHARS: usize = 300;
const FINISHED: VarInt = VarInt::from_u32(0);
const NOT_ALLOWED: VarInt = VarInt::from_u32(1);
const TOO_MANY: VarInt = VarInt::from_u32(2);
const ONLY_THE_LEADER: &str = "Only the device that connected may ask that.";
const UNAVAILABLE: &str = "The other device could not answer.";

/// The servers that help two devices find a way to each other, and carry their encrypted bytes
/// when there is no direct one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Relays {
    /// The public ones of n0, who makes iroh.
    Public,
    /// The user's own, by its `https` address.
    Own(String),
}

impl Relays {
    fn mode(&self) -> Result<RelayMode> {
        match self {
            Self::Public => Ok(RelayMode::Default),
            Self::Own(address) => {
                let url: RelayUrl = address.parse().context("not a relay address")?;
                if url.scheme() != "https" {
                    bail!("a relay address starts with https://");
                }
                Ok(RelayMode::custom([url]))
            }
        }
    }
}

/// What a sync brought to this device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Received {
    /// Logs that got longer here.
    pub logs: usize,
    pub files: usize,
    /// Files the other device does not hold, or that did not check out.
    pub files_left: usize,
}

struct Shared {
    vault: Arc<Vault>,
    /// One fetch of each kind at a time, so two connections never fetch the same thing.
    fetching_logs: Mutex<()>,
    fetching_files: Mutex<()>,
    /// Connections being served, for each device.
    served: StdMutex<HashMap<DeviceId, usize>>,
    /// Everything that runs for the node; `None` once it left the network.
    tasks: StdMutex<Option<JoinSet<()>>>,
}

impl Shared {
    /// Runs `work` until it ends or the node leaves the network.
    fn spawn(&self, work: impl Future<Output = ()> + Send + 'static) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(tasks) = tasks.as_mut() {
            while tasks.try_join_next().is_some() {}
            tasks.spawn(work);
        }
    }

    /// Stops everything that runs for the node, and starts nothing more.
    fn stop(&self) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        tasks.take();
    }
}

/// Counts a connection of a device as served until dropped.
struct Served {
    shared: Arc<Shared>,
    device: DeviceId,
}

impl Served {
    /// `None` when the device has `MOST_PER_DEVICE` already.
    fn begin(shared: &Arc<Shared>, device: &DeviceId) -> Option<Self> {
        let mut served = shared.served.lock().unwrap_or_else(PoisonError::into_inner);
        let count: &mut usize = served.entry(device.clone()).or_default();
        if *count >= MOST_PER_DEVICE {
            return None;
        }
        *count += 1;
        Some(Self {
            shared: Arc::clone(shared),
            device: device.clone(),
        })
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        let mut served = self
            .shared
            .served
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = served.get_mut(&self.device) {
            *count -= 1;
            if *count == 0 {
                served.remove(&self.device);
            }
        }
    }
}

/// Closes a connection however the sync over it ends, cancelled included.
struct Closing(Connection);

impl Drop for Closing {
    fn drop(&mut self) {
        self.0.close(FINISHED, b"");
    }
}

/// The open vault on the network, until `close` or dropped.
pub struct SyncNode {
    endpoint: Endpoint,
    shared: Arc<Shared>,
}

impl Drop for SyncNode {
    fn drop(&mut self) {
        self.shared.stop();
    }
}

/// Journals `error` on one line of bounded length: it may repeat words of the other device.
fn note(what: &str, error: &anyhow::Error) {
    journal::error(&format!(
        "{what}: {}",
        printable(&format!("{error:#}"), JOURNAL_CHARS)
    ));
}

/// Which end of a connection this device is: only the one that connected may ask for a fetch, so
/// two devices never wait for each other.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Led,
    Leading,
}

/// Runs vault work, which reads and writes files, off the network threads.
async fn on_vault<T: Send + 'static>(
    shared: &Arc<Shared>,
    work: impl FnOnce(&Vault) -> Result<T, VaultError> + Send + 'static,
) -> Result<Result<T, VaultError>> {
    let shared: Arc<Shared> = Arc::clone(shared);
    Ok(tokio::task::spawn_blocking(move || work(&shared.vault)).await?)
}

fn device_of(endpoint: &EndpointId) -> Result<DeviceId> {
    DeviceId::try_from(fortress_core::crypto::to_hex(endpoint.as_bytes()))
        .map_err(|_| anyhow!("not a device id"))
}

async fn is_allowed(shared: &Arc<Shared>, device: &DeviceId) -> Result<bool> {
    let device: DeviceId = device.clone();
    Ok(on_vault(shared, move |vault| vault.may_sync_with(&device)).await??)
}

/// The refusal the other device is told: only what the vault words for a person, never a path or
/// an internal error.
fn refusal(error: &VaultError) -> Refused {
    match error {
        VaultError::Rejected(reason) => Refused::new(reason),
        other => {
            journal::error(&format!("a sync request failed: {other}"));
            Refused::new(UNAVAILABLE)
        }
    }
}

impl SyncNode {
    /// Puts the open vault on the network under this device's key.
    pub async fn open(vault: Arc<Vault>, relays: &Relays) -> Result<Self> {
        let builder: Builder = Endpoint::builder(presets::Minimal).relay_mode(relays.mode()?);
        Self::bind(vault, builder).await
    }

    async fn bind(vault: Arc<Vault>, builder: Builder) -> Result<Self> {
        let key: SecretKey = SecretKey::from_bytes(&*vault.device_secret()?);
        let limits: QuicTransportConfig = QuicTransportConfig::builder()
            .max_concurrent_bidi_streams(VarInt::from_u32(MOST_STREAMS))
            .max_concurrent_uni_streams(VarInt::from_u32(0))
            .build();
        // The resolver of iroh asks public servers when the one of this PC does not answer.
        let resolver: DnsResolver = DnsResolver::builder()
            .with_system_defaults()
            .disable_fallback()
            .build();
        let endpoint: Endpoint = builder
            .dns_resolver(resolver)
            .secret_key(key)
            .alpns(vec![PROTOCOL.to_vec()])
            .transport_config(limits)
            .bind()
            .await?;
        let shared: Arc<Shared> = Arc::new(Shared {
            vault,
            fetching_logs: Mutex::new(()),
            fetching_files: Mutex::new(()),
            served: StdMutex::default(),
            tasks: StdMutex::new(Some(JoinSet::new())),
        });
        shared.spawn(accept_all(endpoint.clone(), Arc::clone(&shared)));
        Ok(Self { endpoint, shared })
    }

    /// Where this device can be reached now: its id, its relay and its own addresses.
    #[must_use]
    pub fn address(&self) -> EndpointAddr {
        self.endpoint.addr()
    }

    /// Syncs with the device at `address` both ways: changes first, then files. What arrived
    /// stays when it stops halfway, and the next sync goes on from there.
    pub async fn sync_with(&self, address: EndpointAddr) -> Result<Received> {
        let device: DeviceId = device_of(&address.id)?;
        if !is_allowed(&self.shared, &device).await? {
            bail!("that device does not take part in the vault");
        }
        let connecting = self.endpoint.connect(address, PROTOCOL);
        let connection: Connection = tokio::time::timeout(CONNECT_TIMEOUT, connecting)
            .await
            .context("the other device cannot be reached")??;
        let _closing: Closing = Closing(connection.clone());
        self.shared.spawn(serve(
            connection.clone(),
            Arc::clone(&self.shared),
            device,
            Side::Leading,
        ));
        lead(&connection, &self.shared).await
    }

    /// Leaves the network. A sync under way stops where it is; what it was writing to the vault
    /// ends at the latest when the vault locks.
    pub async fn close(&self) {
        self.shared.stop();
        self.endpoint.close().await;
    }
}

async fn lead(connection: &Connection, shared: &Arc<Shared>) -> Result<Received> {
    let first: usize = fetch_logs(connection, shared).await?;
    done(ask(connection, &Request::FetchLogs).await?)?;
    // The other device may only have learnt from this one that its own changes may travel.
    let second: usize = fetch_logs(connection, shared).await?;
    let (files, theirs): (Result<Received>, Result<Answer>) = tokio::join!(
        fetch_files(connection, shared),
        ask(connection, &Request::FetchFiles)
    );
    done(theirs?)?;
    Ok(Received {
        logs: first + second,
        ..files?
    })
}

fn done(answer: Answer) -> Result<Vec<u8>> {
    Ok(answer?)
}

/// Brings every log that goes further on the other device up to there; returns how many did.
async fn fetch_logs(connection: &Connection, shared: &Arc<Shared>) -> Result<usize> {
    let _one: tokio::sync::MutexGuard<'_, ()> = shared.fetching_logs.lock().await;
    let answer: Vec<u8> = done(ask(connection, &Request::LogEnds).await?)?;
    let theirs: Vec<WireEnd> = serde_json::from_slice(&answer)?;
    let own: DeviceId = on_vault(shared, Vault::device_id).await??;
    let ours: Vec<LogEnd> = on_vault(shared, Vault::log_ends).await??;
    let mut grown: usize = 0;
    for end in theirs {
        let end: LogEnd = end.try_into()?;
        if end.device != own && fetch_log(connection, shared, &ours, &end).await? {
            grown += 1;
        }
    }
    Ok(grown)
}

/// True when the log of `theirs.device`, which ended here as `ours` tells, got longer.
async fn fetch_log(
    connection: &Connection,
    shared: &Arc<Shared>,
    ours: &[LogEnd],
    theirs: &LogEnd,
) -> Result<bool> {
    let mut at: LogEnd = ours
        .iter()
        .find(|end| end.device == theirs.device)
        .cloned()
        .unwrap_or_else(|| LogEnd {
            device: theirs.device.clone(),
            head: Head::EMPTY,
        });
    let start: u64 = at.head.seq;
    while at.head.seq < theirs.head.seq {
        let after: WireEnd = WireEnd::from(&at);
        let part: Vec<u8> = done(ask(connection, &Request::LogPart { after }).await?)?;
        let device: DeviceId = at.device.clone();
        let next: LogEnd =
            on_vault(shared, move |vault| vault.receive_log_part(&device, &part)).await??;
        if next.head.seq <= at.head.seq {
            bail!("the other device gave less than it said it holds");
        }
        at = next;
    }
    Ok(at.head.seq > start)
}

/// Fetches every file missing here. One the other device does not hold, or that does not check
/// out, is left for the next sync and does not stop the others.
async fn fetch_files(connection: &Connection, shared: &Arc<Shared>) -> Result<Received> {
    let _one: tokio::sync::MutexGuard<'_, ()> = shared.fetching_files.lock().await;
    let missing: Vec<MissingBlob> = on_vault(shared, Vault::missing_blobs).await??;
    let mut received: Received = Received::default();
    for blob in missing {
        if fetch_file(connection, shared, &blob).await? {
            received.files += 1;
        } else {
            received.files_left += 1;
        }
    }
    Ok(received)
}

/// What became of a piece of a file.
enum Kept {
    Whole,
    /// More is to come.
    Part,
    /// The file cannot be had now.
    Refused,
}

/// Gives `piece`, which goes at `offset` of the file `id`, to the vault. Fails when no other file
/// could be kept either: the vault was locked.
async fn keep_piece(
    shared: &Arc<Shared>,
    id: &NodeId,
    offset: u64,
    piece: Vec<u8>,
) -> Result<Kept> {
    let id: NodeId = id.clone();
    let taken: Result<bool, VaultError> = on_vault(shared, move |vault| {
        vault.receive_blob_part(&id, offset, &piece)
    })
    .await?;
    match taken {
        Ok(true) => Ok(Kept::Whole),
        Ok(false) => Ok(Kept::Part),
        Err(VaultError::Locked) => Err(VaultError::Locked.into()),
        Err(error) => {
            note("a file could not be received", &error.into());
            Ok(Kept::Refused)
        }
    }
}

/// False when the file cannot be had now. Fails when no other could be either: the connection is
/// lost, or the vault was locked. What arrived until then is kept.
async fn fetch_file(
    connection: &Connection,
    shared: &Arc<Shared>,
    blob: &MissingBlob,
) -> Result<bool> {
    let mut offset: u64 = blob.received;
    if offset == blob.total {
        // All of it arrived, and the vault locked before it was checked.
        return Ok(matches!(
            keep_piece(shared, &blob.id, offset, Vec::new()).await?,
            Kept::Whole
        ));
    }
    loop {
        let id: NodeId = blob.id.clone();
        let Ok(mut reply): Result<Reply, Refused> =
            ask_for(connection, &Request::BlobPart { id, offset }).await?
        else {
            return Ok(false);
        };
        let start: u64 = offset;
        loop {
            let (piece, read): (Vec<u8>, Result<()>) = next_piece(&mut reply).await;
            if piece.is_empty() {
                read?;
                break;
            }
            let length: u64 = piece.len() as u64;
            match keep_piece(shared, &blob.id, offset, piece).await? {
                Kept::Whole => return Ok(true),
                Kept::Refused => return Ok(false),
                Kept::Part => offset += length,
            }
            read?;
        }
        if offset == start {
            return Ok(false);
        }
    }
}

/// The next `KEPT_BYTES` of `reply`, fewer at its end or when the connection is lost, which the
/// result then tells: those that did arrive are worth keeping.
async fn next_piece(reply: &mut Reply) -> (Vec<u8>, Result<()>) {
    let mut piece: Vec<u8> = vec![0; KEPT_BYTES];
    let mut filled: usize = 0;
    let mut read: Result<()> = Ok(());
    while filled < KEPT_BYTES {
        match reply.read(&mut piece[filled..]).await {
            Ok(0) => break,
            Ok(count) => filled += count,
            Err(error) => {
                read = Err(error);
                break;
            }
        }
    }
    piece.truncate(filled);
    (piece, read)
}

async fn accept_all(endpoint: Endpoint, shared: Arc<Shared>) {
    let places: Arc<Semaphore> = Arc::new(Semaphore::new(MOST_CONNECTIONS));
    while let Some(incoming) = endpoint.accept().await {
        let Ok(place): Result<OwnedSemaphorePermit, _> = Arc::clone(&places).try_acquire_owned()
        else {
            incoming.refuse();
            continue;
        };
        let welcoming: Arc<Shared> = Arc::clone(&shared);
        shared.spawn(async move {
            let _place: OwnedSemaphorePermit = place;
            if let Err(error) = welcome(incoming, welcoming).await {
                note("a sync connection failed", &error);
            }
        });
    }
}

/// Serves a device that connected, once its key, which the handshake proved, is found to take
/// part in the vault.
async fn welcome(incoming: Incoming, shared: Arc<Shared>) -> Result<()> {
    let connection: Connection = tokio::time::timeout(HANDSHAKE_TIMEOUT, incoming)
        .await
        .context("no handshake in time")??;
    let device: DeviceId = device_of(&connection.remote_id())?;
    if !is_allowed(&shared, &device).await.unwrap_or(false) {
        connection.close(NOT_ALLOWED, b"not allowed");
        return Ok(());
    }
    let Some(_served): Option<Served> = Served::begin(&shared, &device) else {
        connection.close(TOO_MANY, b"too many connections");
        return Ok(());
    };
    serve(connection, shared, device, Side::Led).await;
    Ok(())
}

/// Answers the requests of `device` until the connection ends, and leaves none running then.
async fn serve(connection: Connection, shared: Arc<Shared>, device: DeviceId, side: Side) {
    let mut answering: JoinSet<()> = JoinSet::new();
    while let Ok(streams) = connection.accept_bi().await {
        while answering.try_join_next().is_some() {}
        let (connection, shared, device): (Connection, Arc<Shared>, DeviceId) =
            (connection.clone(), Arc::clone(&shared), device.clone());
        answering.spawn(async move {
            let answered: Result<()> =
                answer_one(&connection, &shared, &device, side, streams).await;
            // A connection that ended is seen, and told, by whoever leads the sync.
            if let Err(error) = answered
                && connection.close_reason().is_none()
            {
                note("a sync request failed", &error);
            }
        });
    }
}

async fn answer_one(
    connection: &Connection,
    shared: &Arc<Shared>,
    device: &DeviceId,
    side: Side,
    (mut send, mut receive): (SendStream, RecvStream),
) -> Result<()> {
    let request: Request = read_request(&mut receive).await?;
    // Asked each time: the device may have been removed since it connected.
    if !is_allowed(shared, device).await.unwrap_or(false) {
        connection.close(NOT_ALLOWED, b"not allowed");
        return Ok(());
    }
    write_answer(&mut send, answer_to(connection, shared, side, request)).await
}

async fn answer_to(
    connection: &Connection,
    shared: &Arc<Shared>,
    side: Side,
    request: Request,
) -> Result<Answer> {
    let given: Result<Vec<u8>, VaultError> = match request {
        Request::LogEnds => {
            let ends: Result<Vec<LogEnd>, VaultError> = on_vault(shared, Vault::log_ends).await?;
            match ends {
                Ok(ends) => {
                    let ends: Vec<WireEnd> = ends.iter().map(WireEnd::from).collect();
                    Ok(serde_json::to_vec(&ends)?)
                }
                Err(error) => Err(error),
            }
        }
        Request::LogPart { after } => {
            let after: LogEnd = after.try_into()?;
            on_vault(shared, move |vault| vault.log_part(&after)).await?
        }
        Request::BlobPart { id, offset } => {
            on_vault(shared, move |vault| vault.blob_part(&id, offset, u64::MAX)).await?
        }
        Request::FetchLogs | Request::FetchFiles if side == Side::Leading => {
            return Ok(Err(Refused::new(ONLY_THE_LEADER)));
        }
        Request::FetchLogs => return Ok(outcome(fetch_logs(connection, shared).await)),
        Request::FetchFiles => return Ok(outcome(fetch_files(connection, shared).await)),
    };
    Ok(given.map_err(|error| refusal(&error)))
}

fn outcome<T>(fetched: Result<T>) -> Answer {
    fetched.map(|_| Vec::new()).map_err(|error| {
        note("a fetch asked by another device failed", &error);
        Refused::new(UNAVAILABLE)
    })
}

#[cfg(test)]
mod tests;
