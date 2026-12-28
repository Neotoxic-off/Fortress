//! Peer-to-peer sync of an open vault: each device is reached by the key that signs its log, over
//! an encrypted QUIC connection (iroh), directly or through a relay that only sees encrypted
//! bytes. The device that connects leads: it fetches what the other has, then asks it to do the
//! same. The vault checks all that arrives (`fortress_core::vault`).

mod pairing;
mod progress;
mod wire;

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use fortress_core::crypto::from_hex;
use fortress_core::index::NodeId;
use fortress_core::journal;
use fortress_core::oplog::{DeviceId, Head};
use fortress_core::vault::{LogEnd, MissingBlob, Vault, VaultError};
use iroh::dns::DnsResolver;
use iroh::endpoint::{
    Builder, Connection, Incoming, QuicTransportConfig, RecvStream, RelayMode, SendStream, VarInt,
    presets,
};
use iroh::{Endpoint, EndpointId, RelayMap, RelayProtocolVersion, RelayUrl, SecretKey};
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout_at};
use zeroize::Zeroizing;

pub use iroh::EndpointAddr;
#[cfg(any(test, feature = "test-support"))]
pub use pairing::sample_code;
pub use pairing::{Announced, Arrived, Joining, Kind, Number, Pairing, kind_of, pc_name};
pub use progress::{LastSync, Progress, Transfer};

use pairing::{Invitation, MOST_GUESTS};
use progress::{Fetching, Tracker};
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
/// For one fetch of changes, however the other device answers: until it ends, no change can come
/// from another device, such as the removal of the one that stalls. What arrived stays.
const LOGS_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 6 } else { 15 * 60 });
/// For one answer with a part of a file, 8 MiB at most.
const FILE_PART_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 6 } else { 15 * 60 });
/// Both of them in a shared folder, whose people do not all trust each other.
const FOLDER_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 6 } else { 3 * 60 });
/// How long the files of one person may keep those of the others waiting.
const FOLDER_FILES_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 30 } else { 30 * 60 });
/// Bytes of a file kept at once as they arrive: what a lost connection makes this device fetch
/// again.
const KEPT_BYTES: usize = 256 * 1024;
/// Between two exchanges of changes while files, which may take hours, go on.
const EXCHANGE_EVERY: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 30 });
/// Between two reports, to the device that sends files, of how far they are.
const REPORT_EVERY: Duration = Duration::from_secs(2);
/// For the answer to one: a report never holds a sync back for long.
const REPORT_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 10 });
const JOURNAL_CHARS: usize = 300;
const FINISHED: VarInt = VarInt::from_u32(0);
const NOT_ALLOWED: VarInt = VarInt::from_u32(1);
const TOO_MANY: VarInt = VarInt::from_u32(2);
const ONLY_THE_LEADER: &str = "Only the device that connected may ask that.";
const NOT_A_RELAY: &str = "A relay address looks like https://relay.example.org.";
const NO_PART: &str = "that device does not take part in the vault";
const UNREACHABLE: &str = "The other device cannot be reached.";
const TOO_SLOW: &str = "The other device took too long to answer.";
const UNAVAILABLE: &str = "The other device could not answer.";

/// The servers that help two devices find a way to each other, and carry their encrypted bytes
/// when there is no direct one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Relays {
    /// The public ones of n0, who makes iroh.
    Public,
    /// The user's own, by its `https` address.
    Own(String),
    /// None, and nothing leaves this PC.
    #[cfg(any(test, feature = "test-support"))]
    Loopback,
}

impl Relays {
    /// The user's own relay at `address`, which must be an `https` one.
    pub fn own(address: &str) -> Result<Self> {
        let relays: Self = Self::Own(address.trim().to_owned());
        relays.mode()?;
        Ok(relays)
    }

    fn mode(&self) -> Result<RelayMode> {
        match self {
            Self::Public => Ok(RelayMode::Default),
            #[cfg(any(test, feature = "test-support"))]
            Self::Loopback => Ok(RelayMode::Disabled),
            Self::Own(address) => {
                let url: RelayUrl = address.parse().context(NOT_A_RELAY)?;
                if url.scheme() != "https" {
                    bail!(NOT_A_RELAY);
                }
                Ok(RelayMode::custom([url]))
            }
        }
    }

    fn builder(&self) -> Result<Builder> {
        // Over older versions, someone else on the relay can cut the traffic of a device
        // (GHSA-6c8f-xpqm-ff3v).
        let builder: Builder = Endpoint::builder(presets::Minimal)
            .relay_mode(self.mode()?)
            .min_relay_protocol_version(RelayProtocolVersion::V3);
        #[cfg(any(test, feature = "test-support"))]
        if *self == Self::Loopback {
            return Ok(builder.clear_ip_transports().bind_addr("127.0.0.1:0")?);
        }
        Ok(builder)
    }

    /// The address of each. A device waits on one of them, so it is found by its id alone.
    fn urls(&self) -> Result<Vec<RelayUrl>> {
        let map: RelayMap = self.mode()?.relay_map();
        Ok(map.urls())
    }
}

/// What a sync brought to this device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Received {
    /// Logs that got longer here before the files were fetched.
    pub logs: usize,
    pub files: usize,
    /// Files the other device does not hold, or that did not check out.
    pub files_left: usize,
}

struct Shared {
    vault: Arc<Vault>,
    kind: Kind,
    /// One fetch of each kind at a time, so two connections never fetch the same thing.
    fetching_logs: Mutex<()>,
    fetching_files: Mutex<()>,
    /// The fetches of changes from each device wait for one another here first, so one device never
    /// takes more than one place in the wait for `fetching_logs`.
    waiting: StdMutex<HashMap<DeviceId, Arc<Mutex<()>>>>,
    /// The code given to add a device, until it is replaced or taken back.
    invitation: StdMutex<Option<Invitation>>,
    /// Places for devices that say they have the code.
    guests: Semaphore,
    /// Where devices were said to be, beside their relays.
    addresses: StdMutex<HashMap<DeviceId, EndpointAddr>>,
    tracker: Arc<Tracker>,
    /// Told to exchange changes at once during a sync that receives files.
    exchange: watch::Sender<()>,
    /// Connections being served, for each device.
    served: StdMutex<HashMap<DeviceId, usize>>,
    /// Everything that runs for the node; `None` once it left the network.
    tasks: StdMutex<Option<JoinSet<()>>>,
}

impl Shared {
    fn waiting_place(&self, device: &DeviceId) -> Arc<Mutex<()>> {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(waiting.entry(device.clone()).or_default())
    }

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
    relays: Relays,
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

/// The DNS servers of this PC alone: iroh would ask public ones when they do not answer.
fn resolver() -> DnsResolver {
    DnsResolver::builder()
        .with_system_defaults()
        .disable_fallback()
        .build()
}

fn device_of(endpoint: &EndpointId) -> Result<DeviceId> {
    DeviceId::try_from(fortress_core::crypto::to_hex(endpoint.as_bytes()))
        .map_err(|_| anyhow!("not a device id"))
}

async fn is_allowed(shared: &Arc<Shared>, device: &DeviceId) -> Result<bool> {
    let device: DeviceId = device.clone();
    Ok(on_vault(shared, move |vault| vault.may_sync_with(&device)).await??)
}

/// Fails for a device that no longer takes part: it may have been removed during the wait.
async fn require_allowed(shared: &Arc<Shared>, device: &DeviceId) -> Result<()> {
    if is_allowed(shared, device).await? {
        Ok(())
    } else {
        bail!(NO_PART)
    }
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
        let reading: Arc<Vault> = Arc::clone(&vault);
        let (secret, is_shared): (Zeroizing<[u8; 32]>, bool) =
            tokio::task::spawn_blocking(move || {
                Ok::<_, VaultError>((reading.device_secret()?, reading.is_shared()?))
            })
            .await??;
        let kind: Kind = if is_shared { Kind::Folder } else { Kind::Vault };
        let key: SecretKey = SecretKey::from_bytes(&secret);
        let limits: QuicTransportConfig = QuicTransportConfig::builder()
            .max_concurrent_bidi_streams(VarInt::from_u32(MOST_STREAMS))
            .max_concurrent_uni_streams(VarInt::from_u32(0))
            .build();
        let endpoint: Endpoint = relays
            .builder()?
            .dns_resolver(resolver())
            .secret_key(key)
            .alpns(vec![PROTOCOL.to_vec(), kind.protocol().to_vec()])
            .transport_config(limits)
            .bind()
            .await?;
        let shared: Arc<Shared> = Arc::new(Shared {
            vault,
            kind,
            fetching_logs: Mutex::new(()),
            fetching_files: Mutex::new(()),
            waiting: StdMutex::default(),
            invitation: StdMutex::default(),
            guests: Semaphore::new(MOST_GUESTS),
            addresses: StdMutex::default(),
            tracker: Arc::default(),
            exchange: watch::Sender::new(()),
            served: StdMutex::default(),
            tasks: StdMutex::new(Some(JoinSet::new())),
        });
        if kind == Kind::Folder {
            // A removal may have stopped before the key changed.
            renew_key(&shared).await?;
        }
        shared.spawn(accept_all(endpoint.clone(), Arc::clone(&shared)));
        Ok(Self {
            endpoint,
            relays: relays.clone(),
            shared,
        })
    }

    /// Where this device can be reached now: its id, its relay and its own addresses.
    fn address(&self) -> EndpointAddr {
        #[cfg(any(test, feature = "test-support"))]
        if self.relays == Relays::Loopback {
            return self
                .endpoint
                .bound_sockets()
                .into_iter()
                .fold(EndpointAddr::new(self.endpoint.id()), |address, socket| {
                    address.with_ip_addr(socket)
                });
        }
        self.endpoint.addr()
    }

    /// Remembers that a device may be found at `address`, beside its relays.
    pub fn remember(&self, address: EndpointAddr) -> Result<()> {
        self.shared
            .addresses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(device_of(&address.id)?, address);
        Ok(())
    }

    #[must_use]
    pub fn progress(&self) -> Progress {
        self.shared.tracker.read()
    }

    /// Exchanges changes now over the syncs this device leads that are receiving files.
    pub fn exchange_now(&self) {
        self.shared.exchange.send_replace(());
    }

    /// Like `sync_with`, wherever `device` is now.
    pub async fn sync_device(&self, device: &DeviceId) -> Result<Received> {
        let id: [u8; 32] = from_hex(device.as_str()).context("not a device id")?;
        let known: Option<EndpointAddr> = self
            .shared
            .addresses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(device)
            .cloned();
        let address: EndpointAddr = match known {
            Some(address) => address,
            None => EndpointAddr::new(EndpointId::from_bytes(&id)?),
        };
        let relays: Vec<RelayUrl> = self.relays.urls()?;
        self.sync_with(
            relays
                .into_iter()
                .fold(address, EndpointAddr::with_relay_url),
        )
        .await
    }

    /// Syncs with the device at `address` both ways: changes first, then files. What arrived
    /// stays when it stops halfway, and the next sync goes on from there.
    async fn sync_with(&self, address: EndpointAddr) -> Result<Received> {
        let device: DeviceId = device_of(&address.id)?;
        require_allowed(&self.shared, &device).await?;
        let connecting = self.endpoint.connect(address, PROTOCOL);
        let connection: Connection = tokio::time::timeout(CONNECT_TIMEOUT, connecting)
            .await
            .context(UNREACHABLE)?
            .context(UNREACHABLE)?;
        let _closing: Closing = Closing(connection.clone());
        self.shared.spawn(serve(
            connection.clone(),
            Arc::clone(&self.shared),
            device.clone(),
            Side::Leading,
        ));
        let received: Received = lead(&connection, &self.shared).await?;
        self.shared.tracker.synced(&device, is_relayed(&connection));
        Ok(received)
    }

    /// Stops all that runs at once: nothing is asked of the vault from here on. A sync under way
    /// stops where it is; what it was writing to the vault ends at the latest when that locks.
    pub fn stop(&self) {
        self.cancel_pairing();
        self.shared.stop();
    }

    /// Stops, and tells the other devices.
    pub async fn close(&self) {
        self.stop();
        self.endpoint.close().await;
    }
}

fn is_relayed(connection: &Connection) -> bool {
    connection
        .paths()
        .iter()
        .any(|path| path.is_selected() && path.is_relay())
}

async fn lead(connection: &Connection, shared: &Arc<Shared>) -> Result<Received> {
    // From here on, so none told during an exchange is missed.
    let again: watch::Receiver<()> = shared.exchange.subscribe();
    let logs: usize = exchange_logs(connection, shared).await?;
    let transfer = async {
        tokio::join!(
            fetch_files(connection, shared),
            ask(connection, &Request::FetchFiles)
        )
    };
    // A removal, above all, must not wait for the files.
    let (files, theirs): (Result<Received>, Result<Answer>) = tokio::select! {
        ended = transfer => ended,
        failed = keep_exchanging(connection, shared, again) => return Err(failed),
    };
    done(theirs?)?;
    Ok(Received { logs, ..files? })
}

/// Exchanges changes again and again; returns why it no longer can.
async fn keep_exchanging(
    connection: &Connection,
    shared: &Arc<Shared>,
    mut again: watch::Receiver<()>,
) -> anyhow::Error {
    loop {
        next_exchange(&mut again).await;
        if let Err(error) = exchange_logs(connection, shared).await {
            return error;
        }
    }
}

/// Waits until `again` tells, `EXCHANGE_EVERY` at most.
async fn next_exchange(again: &mut watch::Receiver<()>) {
    // An error is the end of the wait.
    let _told: Result<_, _> = tokio::time::timeout(EXCHANGE_EVERY, again.changed()).await;
}

/// Brings the changes of each device to the other; returns how many logs got longer here.
async fn exchange_logs(connection: &Connection, shared: &Arc<Shared>) -> Result<usize> {
    let first: usize = fetch_logs(connection, shared).await?;
    done(ask(connection, &Request::FetchLogs).await?)?;
    // The other device may only have learnt from this one that its own changes may travel.
    Ok(first + fetch_logs(connection, shared).await?)
}

fn done(answer: Answer) -> Result<Vec<u8>> {
    Ok(answer?)
}

/// Brings every log that goes further on the other device up to there; returns how many did.
async fn fetch_logs(connection: &Connection, shared: &Arc<Shared>) -> Result<usize> {
    let device: DeviceId = device_of(&connection.remote_id())?;
    let place: Arc<Mutex<()>> = shared.waiting_place(&device);
    let _first: tokio::sync::MutexGuard<'_, ()> = place.lock().await;
    let _one: tokio::sync::MutexGuard<'_, ()> = shared.fetching_logs.lock().await;
    require_allowed(shared, &device).await?;
    let limit: Duration = match shared.kind {
        Kind::Vault => LOGS_LIMIT,
        Kind::Folder => FOLDER_LIMIT,
    };
    tokio::time::timeout(limit, fetch_each_log(connection, shared))
        .await
        .context(TOO_SLOW)?
}

async fn fetch_each_log(connection: &Connection, shared: &Arc<Shared>) -> Result<usize> {
    let _fetching: Fetching = Fetching::begin(&shared.tracker);
    // First: the changes of a shared folder may be sealed with a key it got since.
    if shared.kind == Kind::Folder {
        fetch_keys(connection, shared).await?;
    }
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
    if grown > 0 && shared.kind == Kind::Folder {
        renew_key(shared).await?;
    }
    Ok(grown)
}

async fn fetch_keys(connection: &Connection, shared: &Arc<Shared>) -> Result<()> {
    let keys: Zeroizing<Vec<u8>> =
        Zeroizing::new(done(ask(connection, &Request::FolderKeys).await?)?);
    Ok(on_vault(shared, move |vault| vault.offer_folder_keys(&keys)).await??)
}

/// What arrived may tell of a removal the key in use does not account for: an owner then changes
/// the key, which goes out at the next exchange.
async fn renew_key(shared: &Arc<Shared>) -> Result<()> {
    if on_vault(shared, Vault::renew_folder_key).await?? {
        shared.exchange.send_replace(());
    }
    Ok(())
}

/// True when the log of `theirs.device`, which ended here as `ours` tells, got longer. A log the
/// vault refuses, such as one its device wrote twice, does not stop the others.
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
        let part: Vec<u8> = match ask(connection, &Request::LogPart { after }).await? {
            Ok(part) => part,
            Err(refused) => {
                note("the changes of a device were not given", &refused.into());
                break;
            }
        };
        let device: DeviceId = at.device.clone();
        let tracker: Arc<Tracker> = Arc::clone(&shared.tracker);
        // Told with the change: it stays even when this sync stops meanwhile.
        let received = on_vault(shared, move |vault| {
            let end: LogEnd = vault.receive_log_part(&device, &part)?;
            tracker.arrived();
            Ok(end)
        });
        let next: LogEnd = match received.await? {
            Ok(next) => next,
            Err(VaultError::Locked) => return Err(VaultError::Locked.into()),
            Err(error) => {
                note("the changes of a device were refused", &error.into());
                break;
            }
        };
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
    // Files may take hours to come from one device: a sync with another does not wait for them.
    let Ok(_one): Result<tokio::sync::MutexGuard<'_, ()>, _> = shared.fetching_files.try_lock()
    else {
        return Ok(Received::default());
    };
    let _fetching: Fetching = Fetching::begin(&shared.tracker);
    let missing: Vec<MissingBlob> = on_vault(shared, Vault::missing_blobs).await??;
    let bytes: u64 = missing.iter().map(|blob| blob.total - blob.received).sum();
    shared.tracker.to_fetch(missing.len() as u64, bytes);
    if missing.is_empty() {
        return Ok(Received::default());
    }
    let (under_way, ended): (watch::Sender<()>, watch::Receiver<()>) = watch::channel(());
    let fetching = async move {
        let received: Result<Received> = fetch_each_file(connection, shared, missing).await;
        drop(under_way);
        received
    };
    let (received, ()) = tokio::join!(fetching, report(connection, shared, ended));
    received
}

async fn fetch_each_file(
    connection: &Connection,
    shared: &Arc<Shared>,
    missing: Vec<MissingBlob>,
) -> Result<Received> {
    let mut received: Received = Received::default();
    let started: Instant = Instant::now();
    for blob in missing {
        if shared.kind == Kind::Folder && started.elapsed() > FOLDER_FILES_LIMIT {
            received.files_left += 1;
            continue;
        }
        if fetch_file(connection, shared, &blob).await? {
            received.files += 1;
            shared.tracker.file_arrived();
        } else {
            received.files_left += 1;
        }
    }
    Ok(received)
}

/// Tells the other device how far its files are, until `ended` closes. Stops at the first failure:
/// an older Fortress does not know the request, and the sync goes on without.
async fn report(connection: &Connection, shared: &Arc<Shared>, mut ended: watch::Receiver<()>) {
    loop {
        if !tell(connection, shared.tracker.read().receiving).await {
            return;
        }
        if tokio::time::timeout(REPORT_EVERY, ended.changed())
            .await
            .is_ok()
        {
            break;
        }
    }
    tell(connection, Transfer::default()).await;
}

async fn tell(connection: &Connection, transfer: Transfer) -> bool {
    let request: Request = Request::Receiving { transfer };
    let told = tokio::time::timeout(REPORT_LIMIT, ask(connection, &request)).await;
    matches!(told, Ok(Ok(Ok(_))))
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
    let device: DeviceId = device_of(&connection.remote_id())?;
    let limit: Duration = match shared.kind {
        Kind::Vault => FILE_PART_LIMIT,
        Kind::Folder => FOLDER_LIMIT,
    };
    let mut offset: u64 = blob.received;
    if offset == blob.total {
        // All of it arrived, and the vault locked before it was checked.
        return Ok(matches!(
            keep_piece(shared, &blob.id, offset, Vec::new()).await?,
            Kept::Whole
        ));
    }
    loop {
        require_allowed(shared, &device).await?;
        let request: Request = Request::BlobPart {
            id: blob.id.clone(),
            offset,
        };
        let ends_at: Instant = Instant::now() + limit;
        let asked = ask_for(connection, &request);
        let answered: Result<Reply, Refused> =
            timeout_at(ends_at, asked).await.context(TOO_SLOW)??;
        let Ok(mut reply): Result<Reply, Refused> = answered else {
            return Ok(false);
        };
        let start: u64 = offset;
        loop {
            let (piece, read): (Vec<u8>, Result<()>) = timeout_at(ends_at, next_piece(&mut reply))
                .await
                .context(TOO_SLOW)?;
            if piece.is_empty() {
                read?;
                break;
            }
            let length: u64 = piece.len() as u64;
            let kept: Kept = keep_piece(shared, &blob.id, offset, piece).await?;
            if matches!(kept, Kept::Refused) {
                return Ok(false);
            }
            shared.tracker.bytes_arrived(length);
            if matches!(kept, Kept::Whole) {
                return Ok(true);
            }
            offset += length;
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
    if connection.alpn() == shared.kind.protocol() {
        return pairing::receive_guest(connection, shared, device).await;
    }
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
    // None may still note a report after this.
    answering.shutdown().await;
    shared.tracker.sending(&device, Transfer::default());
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
    write_answer(
        &mut send,
        answer_to(connection, shared, (device, side), request),
    )
    .await
}

async fn answer_to(
    connection: &Connection,
    shared: &Arc<Shared>,
    (device, side): (&DeviceId, Side),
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
        Request::FolderKeys => {
            on_vault(shared, |vault| {
                vault.folder_keys().map(|keys| keys.to_vec())
            })
            .await?
        }
        Request::LogPart { after } => {
            let after: LogEnd = after.try_into()?;
            on_vault(shared, move |vault| vault.log_part(&after)).await?
        }
        Request::BlobPart { id, offset } => {
            on_vault(shared, move |vault| vault.blob_part(&id, offset, u64::MAX)).await?
        }
        Request::Receiving { transfer } => {
            shared.tracker.sending(device, transfer);
            Ok(Vec::new())
        }
        Request::FetchLogs | Request::FetchFiles if side == Side::Leading => {
            return Ok(Err(Refused::new(ONLY_THE_LEADER)));
        }
        Request::FetchLogs => return Ok(outcome(fetch_logs(connection, shared).await)),
        Request::FetchFiles => {
            let fetched: Result<Received> = fetch_files(connection, shared).await;
            if fetched.is_ok() {
                shared.tracker.synced(device, is_relayed(connection));
            }
            return Ok(outcome(fetched));
        }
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
