//! The devices of the vault: the list, adding one with a code, removing one, and joining the
//! vault of another device.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use tokio::task::AbortHandle;

use super::folders::{Newcomer, Scoped};
use super::syncing::Alone;
use super::{ApiError, AppState, blocking, internal};
use fortress_core::config::vault_root;
use fortress_core::journal;
use fortress_core::oplog::{DeviceId, Role, Standing, VaultId};
use fortress_core::secret::Secret;
use fortress_core::vault::{
    Joined, KnownDevice, Share, Vault, VaultError, new_share_secret, share_location,
};
use fortress_sync::{
    Announced, Arrived, Joining, Kind, LastSync, Pairing, Progress, Relays, SyncNode, Transfer,
    kind_of,
};

const NOT_ADDING: &str = "No device is being added.";
const NOT_READY: &str = "This vault cannot add devices now.";
const FOLDER_IN_USE: &str =
    "That folder holds a \u{201c}Fortress Vault\u{201d} folder already. Choose another one.";
const UNNAMED: &str = "Unnamed device";
const JOIN_CANCELLED: &str = "Joining the vault was cancelled.";
const NOTHING_ARRIVED: &str = "No vault waits for your answer.";
const FOR_A_FOLDER: &str = "That is an invitation to a shared folder. Open your vault first, then choose Join a Shared Folder.";
const FOR_A_VAULT: &str = "That code adds a device to someone\u{2019}s own vault. Ask for an invitation to the folder instead.";
const ALREADY_IN: &str =
    "This device has that folder already. To join it again, leave it here first.";
/// Shown for a folder joined here that does not open, as only its content tells its name.
const JOINED_FOLDER: &str = "Shared folder";
const VAULT_OPEN: &str = "A vault is open on this device now. Lock it, then start again.";

/// Joining the vault of another device, on the device that joins.
#[derive(Default)]
pub(super) enum Join {
    #[default]
    Idle,
    /// Until the user confirmed on the other device. `attempt` tells one use of a code from the
    /// next.
    Waiting {
        attempt: u64,
        task: AbortHandle,
    },
    /// The vault came, and nothing is written until the user said that the other device shows
    /// this one: anyone on the network could have sent a vault of theirs.
    Arrived(Box<(Arrived, JoinPlan)>),
    Joined,
    Failed(String),
}

fn rejected(reason: &str) -> ApiError {
    ApiError(VaultError::Rejected(reason.to_owned()))
}

/// What the user is told of a failure of the network, which is worded for them; the cause goes
/// to the journal.
pub(super) fn told(error: anyhow::Error) -> ApiError {
    match error.downcast::<VaultError>() {
        Ok(error) => ApiError(error),
        Err(error) => {
            journal::error(&format!("devices: {}", journal::reason(&error)));
            rejected(&error.to_string())
        }
    }
}

fn seconds(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Device {
    id: DeviceId,
    name: Option<String>,
    standing: &'static str,
    is_this_one: bool,
}

impl From<KnownDevice> for Device {
    fn from(device: KnownDevice) -> Self {
        Self {
            id: device.id,
            name: device.name,
            standing: match device.standing {
                Standing::Creator => "creator",
                Standing::Approved => "approved",
                Standing::Waiting => "waiting",
                Standing::Removed => "removed",
            },
            is_this_one: device.is_this_one,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DeviceList {
    devices: Vec<Device>,
    /// This device created the vault, so it may add others.
    can_manage: bool,
    /// The user's own relay; null for the public ones.
    relay: Option<String>,
}

/// Reads every log: the page asks once, then follows `sync_status`.
pub(super) async fn list_devices(
    State(state): State<AppState>,
) -> Result<Json<DeviceList>, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    let relay: Option<String> = state.0.config.sync_relay(vault.root())?;
    let (known, can_manage): (Vec<KnownDevice>, bool) =
        blocking(move || Ok((vault.known_devices()?, vault.is_creator()?))).await?;
    Ok(Json(DeviceList {
        devices: known.into_iter().map(Device::from).collect(),
        can_manage,
        relay,
    }))
}

#[derive(Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(super) enum PairingStatus {
    Idle,
    Waiting { seconds_left: u64 },
    Asking { name: String },
    Sending,
    Added { name: String },
    Declined,
    Failed { reason: String },
}

impl From<Pairing> for PairingStatus {
    fn from(pairing: Pairing) -> Self {
        match pairing {
            Pairing::Idle => Self::Idle,
            Pairing::Waiting { left } => Self::Waiting {
                seconds_left: left.as_secs(),
            },
            Pairing::Asking { name } => Self::Asking { name },
            Pairing::Sending => Self::Sending,
            Pairing::Added { name } => Self::Added { name },
            Pairing::Declined => Self::Declined,
            Pairing::Failed { reason } => Self::Failed { reason },
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DeviceSync {
    id: DeviceId,
    /// In seconds since 1970.
    at: u64,
    relayed: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct TransferStatus {
    /// Bytes may move now, so a time left can be told.
    active: bool,
    #[serde(flatten)]
    transfer: Transfer,
}

fn receiving(all: &[Progress]) -> TransferStatus {
    let waiting = || all.iter().filter(|one| one.receiving.files_left > 0);
    TransferStatus {
        active: waiting().any(|one| one.fetching > 0),
        transfer: waiting().map(|one| one.receiving).sum(),
    }
}

fn sending(all: &[Progress]) -> TransferStatus {
    let transfer: Transfer = all
        .iter()
        .flat_map(|one| one.sending.values().copied())
        .sum();
    TransferStatus {
        active: transfer.files_left > 0,
        transfer,
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SyncStatus {
    /// The vault is on the network.
    on: bool,
    syncing: bool,
    /// Grows each time something arrived, so the page knows to list the files again.
    arrivals: u64,
    files_left: u64,
    /// Here and in the open shared folders together.
    receiving: TransferStatus,
    sending: TransferStatus,
    last_syncs: Vec<DeviceSync>,
    pairing: PairingStatus,
}

/// Cheap: the page asks every few seconds.
pub(super) async fn sync_status(Scoped(state): Scoped) -> Result<Json<SyncStatus>, ApiError> {
    let node: Option<Arc<SyncNode>> = state.sync_node()?;
    let progress: Progress = node.as_ref().map_or_default(|node| node.progress());
    let mut all: Vec<Progress> = vec![progress.clone()];
    if !state.is_about_a_folder() {
        for folder in state.each_folder()? {
            all.extend(folder.sync_node()?.map(|node| node.progress()));
        }
    }
    Ok(Json(SyncStatus {
        on: node.is_some(),
        syncing: progress.fetching > 0,
        arrivals: progress.arrivals,
        files_left: progress.receiving.files_left,
        receiving: receiving(&all),
        sending: sending(&all),
        last_syncs: progress
            .last_syncs
            .into_iter()
            .map(|(id, LastSync { at, relayed })| DeviceSync {
                id,
                at: seconds(at),
                relayed,
            })
            .collect(),
        pairing: node.map_or(Pairing::Idle, |node| node.pairing()).into(),
    }))
}

pub(super) async fn sync_now(Scoped(state): Scoped) -> Result<StatusCode, ApiError> {
    state.start_sync(Alone::StaysOff).await?;
    state.sync_now()?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
pub(super) struct Invitation {
    code: String,
}

/// Makes the code another device joins with; one given before stops working.
pub(super) async fn invite(State(state): State<AppState>) -> Result<Json<Invitation>, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    // Before the vault goes on the network for nothing. The role is for shared folders only.
    if !blocking(move || vault.is_creator()).await? {
        return Err(rejected(
            "Only the device that created the vault can add others.",
        ));
    }
    match state.invite(Role::Viewer).await? {
        Some(Ok(code)) => Ok(Json(Invitation { code })),
        Some(Err(error)) => {
            state.leave_if_alone().await?;
            Err(told(error))
        }
        None => Err(rejected(NOT_READY)),
    }
}

#[derive(Deserialize)]
pub(super) struct PairingAnswer {
    /// What the user typed from the screen of the other device; null turns it away.
    number: Option<String>,
}

pub(super) async fn answer_pairing(
    Scoped(state): Scoped,
    Json(answer): Json<PairingAnswer>,
) -> Result<StatusCode, ApiError> {
    let node: Arc<SyncNode> = state.sync_node()?.ok_or_else(|| rejected(NOT_ADDING))?;
    match answer.number {
        Some(number) => node.enter_number(&number),
        None => node.decline_pairing(),
    }
    .map_err(told)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Takes the code back, and the vault off the network when no other device needs it there.
pub(super) async fn cancel_pairing(Scoped(state): Scoped) -> Result<StatusCode, ApiError> {
    if let Some(node) = state.sync_node()? {
        node.cancel_pairing();
        state.leave_if_alone().await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct DeviceChoice {
    id: DeviceId,
}

pub(super) async fn remove_device(
    State(state): State<AppState>,
    Json(choice): Json<DeviceChoice>,
) -> Result<StatusCode, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    blocking(move || vault.remove_device(&choice.id)).await?;
    // The others learn it now, not at the next round.
    state.sync_now()?;
    state.leave_if_alone().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct DeviceRename {
    id: DeviceId,
    name: String,
}

pub(super) async fn rename_device(
    State(state): State<AppState>,
    Json(change): Json<DeviceRename>,
) -> Result<StatusCode, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    blocking(move || vault.rename_device(&change.id, &change.name)).await?;
    state.sync_now()?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct RelayChoice {
    /// Null for the public ones.
    relay: Option<String>,
}

pub(super) async fn choose_relay(
    State(state): State<AppState>,
    Json(choice): Json<RelayChoice>,
) -> Result<StatusCode, ApiError> {
    let relays: Relays = match choice.relay.as_deref() {
        Some(address) => Relays::own(address).map_err(told)?,
        None => Relays::Public,
    };
    keep_relays(&state, state.vault()?.root(), &relays)?;
    state.stop_sync()?;
    state.start_sync(Alone::StaysOff).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Uses `relays` for the vault at `root` from now on.
fn keep_relays(state: &AppState, root: &Path, relays: &Relays) -> Result<(), ApiError> {
    let own: Option<String> = if let Relays::Own(address) = relays {
        Some(address.clone())
    } else {
        None
    };
    Ok(state.0.config.choose_sync_relay(root, own)?)
}

fn joining(state: &AppState) -> Result<MutexGuard<'_, Join>, ApiError> {
    let slot: &Mutex<Join> = &state.0.join;
    slot.lock().map_err(|_| internal("join lock poisoned"))
}

/// A PC of the local network that adds a device now.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct NearbyPc {
    pub name: String,
    pub code: String,
}

/// Where a PC tells the others that it adds one. Both ways wait for the network.
pub trait LocalNetwork: Send + Sync {
    fn announce(&self, name: &str, code: &str) -> anyhow::Result<Announced>;
    fn find(&self) -> anyhow::Result<Vec<NearbyPc>>;
}

/// The PCs that add a device now; it listens for a few seconds.
pub(super) async fn nearby(State(state): State<AppState>) -> Result<Json<Vec<NearbyPc>>, ApiError> {
    let network: Arc<dyn LocalNetwork> = Arc::clone(&state.0.network);
    Ok(Json(
        blocking(move || Ok(network.find())).await?.map_err(told)?,
    ))
}

/// What this device is called on the screens of the others.
pub(super) fn computer_name(state: &AppState) -> String {
    let name: &Option<String> = &state.0.vault_guards.device_name;
    name.clone().unwrap_or_else(|| UNNAMED.to_owned())
}

#[derive(Deserialize)]
pub(super) struct JoinRequest {
    code: String,
    location: String,
}

#[derive(Serialize)]
pub(super) struct JoinStarted {
    number: String,
}

/// Uses a code on this device, then waits in the background until the user typed `number` on the
/// device that gave it.
pub(super) async fn start_join(
    State(state): State<AppState>,
    Json(request): Json<JoinRequest>,
) -> Result<Json<JoinStarted>, ApiError> {
    stop_join(&state).await?;
    let attempt: u64 = state.0.join_attempts.load(Ordering::Relaxed);
    let location: PathBuf = PathBuf::from(request.location);
    super::session::require_granted(&state, &location)?;
    require_kind(&request.code, Kind::Folder, FOR_A_FOLDER)?;
    let root: PathBuf = vault_root(&location);
    let checked: PathBuf = root.clone();
    if blocking(move || Ok(checked.try_exists()?)).await? {
        return Err(rejected(FOLDER_IN_USE));
    }
    begin(&state, attempt, request.code, Target::Vault { root }).await
}

#[derive(Deserialize)]
pub(super) struct FolderJoinRequest {
    code: String,
    /// What the others will see the user as.
    me: String,
}

/// Uses an invitation to a shared folder, which goes into the open vault, as `start_join` does.
pub(super) async fn start_folder_join(
    State(state): State<AppState>,
    Json(request): Json<FolderJoinRequest>,
) -> Result<Json<JoinStarted>, ApiError> {
    stop_join(&state).await?;
    let attempt: u64 = state.0.join_attempts.load(Ordering::Relaxed);
    require_kind(&request.code, Kind::Vault, FOR_A_VAULT)?;
    let checked: AppState = state.clone();
    blocking(move || Ok(checked.require_room_for_a_folder()?)).await?;
    let me: String = request.me.trim().to_owned();
    begin(&state, attempt, request.code, Target::Folder { me }).await
}

/// Refuses a code of the kind `wrong`; one that is no code at all is refused where it is read.
fn require_kind(code: &str, wrong: Kind, reason: &str) -> Result<(), ApiError> {
    if kind_of(code) == Some(wrong) {
        return Err(rejected(reason));
    }
    Ok(())
}

async fn begin(
    state: &AppState,
    attempt: u64,
    code: String,
    target: Target,
) -> Result<Json<JoinStarted>, ApiError> {
    let relays: Relays = match &state.0.sync.fixed_relays {
        Some(fixed) => fixed.clone(),
        None => state.relays()?.for_code(&code).map_err(told)?,
    };
    let (tell, number): (NumberSender, oneshot::Receiver<_>) = oneshot::channel();
    let plan: JoinPlan = JoinPlan {
        code,
        target,
        relays,
    };
    begin_join(state, attempt, plan, tell)?;
    let number: String = number.await.map_err(|_| rejected(JOIN_CANCELLED))??;
    Ok(Json(JoinStarted { number }))
}

type NumberSender = oneshot::Sender<Result<String, ApiError>>;

pub(super) struct JoinPlan {
    code: String,
    target: Target,
    relays: Relays,
}

/// Where what arrives goes.
enum Target {
    /// The user's vault, made at `root`, which becomes the one shown.
    Vault { root: PathBuf },
    /// A shared folder of the open vault, in which the others see the user as `me`.
    Folder { me: String },
}

/// `attempt` was read before the checks: a cancel or another join since then raised the count.
fn begin_join(
    state: &AppState,
    attempt: u64,
    plan: JoinPlan,
    tell: NumberSender,
) -> Result<(), ApiError> {
    // Held until the task is known, so its end is never overwritten.
    let mut slot: MutexGuard<'_, Join> = joining(state)?;
    if state.0.join_attempts.fetch_add(1, Ordering::Relaxed) != attempt {
        return Err(rejected(JOIN_CANCELLED));
    }
    let task: AbortHandle = tokio::spawn(join(state.clone(), attempt, plan, tell)).abort_handle();
    *slot = Join::Waiting { attempt, task };
    Ok(())
}

/// Joins a vault from the code to what it starts from, which then waits for `confirm_join`. A
/// cancel stops it anywhere.
async fn join(state: AppState, attempt: u64, plan: JoinPlan, tell: NumberSender) {
    let name: String = match &plan.target {
        Target::Vault { .. } => computer_name(&state),
        Target::Folder { me } => me.clone(),
    };
    let started: Joining = match Joining::start(&plan.code, &plan.relays, &name).await {
        Ok(started) => started,
        Err(error) => {
            // Before the answer, so the page can try again at once.
            note_join_end(end_attempt(&state, attempt, Join::Idle));
            // Nobody waits any more: the page went away.
            let _gone: Result<(), _> = tell.send(Err(told(error)));
            return;
        }
    };
    let _gone: Result<(), _> = tell.send(Ok(started.number.clone()));
    let received: anyhow::Result<Arrived> = started.receive().await;
    let ended: Join = match received {
        Ok(arrived) => Join::Arrived(Box::new((arrived, plan))),
        Err(error) => Join::Failed(told(error).0.to_string()),
    };
    note_join_end(end_attempt(&state, attempt, ended));
}

fn note_join_end(ended: Result<(), ApiError>) {
    if let Err(error) = ended {
        journal::error(&format!("join: {}", error.0));
    }
}

/// Records how `attempt` ended, unless it was cancelled or replaced.
fn end_attempt(state: &AppState, attempt: u64, ended: Join) -> Result<(), ApiError> {
    let mut slot: MutexGuard<'_, Join> = joining(state)?;
    if slot.is_attempt(attempt) {
        *slot = ended;
    }
    Ok(())
}

/// Once the user said that the other device shows this one as being added.
pub(super) async fn confirm_join(
    State(state): State<AppState>,
) -> Result<Json<JoinStatus>, ApiError> {
    Ok(Json(blocking(move || Ok(settle(&state)?)).await?))
}

/// Makes the vault that arrived and shows it. The slot is held all along, so a cancel comes before
/// anything is written or once all is done.
fn settle(state: &AppState) -> Result<JoinStatus, ApiError> {
    let mut slot: MutexGuard<'_, Join> = joining(state)?;
    let (arrived, plan): (Arrived, JoinPlan) = match std::mem::take(&mut *slot) {
        Join::Arrived(waiting) => *waiting,
        other => {
            *slot = other;
            return Err(rejected(NOTHING_ARRIVED));
        }
    };
    let made: Result<(), ApiError> = match &plan.target {
        Target::Vault { root } => write_and_show(state, &arrived, root, &plan.relays),
        Target::Folder { me } => add_folder(state, &arrived, me, &plan.relays),
    };
    *slot = match made {
        Ok(()) => {
            arrived.keep();
            Join::Joined
        }
        Err(error) => Join::Failed(error.0.to_string()),
    };
    Ok(slot.status())
}

fn write_and_show(
    state: &AppState,
    arrived: &Arrived,
    root: &Path,
    relays: &Relays,
) -> Result<(), ApiError> {
    // The user went on with another vault: it must not lock under their hands.
    if let Ok(vault) = state.vault()
        && vault.is_unlocked()?
    {
        return Err(rejected(VAULT_OPEN));
    }
    let joined: Joined = arrived.write(root, &state.devices()).map_err(told)?;
    let shown: Result<(), ApiError> = keep_relays(state, root, relays)
        .and_then(|()| Ok(state.show_joined(root.to_path_buf())?))
        .and_then(|()| state.sync().start_from(arrived.host().clone()));
    if shown.is_err() {
        joined.undo(&state.devices());
        note_join_end(keep_relays(state, root, &Relays::Public));
    }
    shown
}

fn remove_place(place: &Path) -> Result<(), ApiError> {
    Ok(std::fs::remove_dir_all(place).map_err(VaultError::from)?)
}

/// Makes the shared folder that arrived inside the open vault, and opens it.
fn add_folder(
    state: &AppState,
    arrived: &Arrived,
    me: &str,
    relays: &Relays,
) -> Result<(), ApiError> {
    let home: Arc<Vault> = state.vault()?;
    if !home.is_unlocked()? {
        return Err(ApiError(VaultError::Locked));
    }
    let id: VaultId = *arrived.folder().ok_or_else(|| rejected(NOTHING_ARRIVED))?;
    let (place, root): (PathBuf, PathBuf) =
        (share_location(home.root(), &id), home.share_root(&id));
    if place.try_exists().map_err(VaultError::from)? {
        return Err(rejected(ALREADY_IN));
    }
    // The id is the other's word: the keys of both would take each other's place.
    if home.vault_id()? == Some(id) {
        return Err(rejected(NOTHING_ARRIVED));
    }
    std::fs::create_dir_all(&place).map_err(VaultError::from)?;
    let secret: Secret = new_share_secret()?;
    let written: Result<Joined, ApiError> = arrived
        .write_folder(&root, &state.devices(), secret.as_str())
        .map_err(told);
    let joined: Joined = match written {
        Ok(joined) => joined,
        Err(error) => {
            note_join_end(remove_place(&place));
            return Err(error);
        }
    };
    let made: Result<(), ApiError> = keep_relays(state, &root, relays).and_then(|()| {
        let share: Share = Share::new(id, arrived.device_id(), secret, JOINED_FOLDER.to_owned());
        let newcomer: Newcomer = Newcomer {
            me: me.to_owned(),
            host: arrived.host().clone(),
        };
        state.keep_folder(&share, Some(newcomer))
    });
    if made.is_err() {
        note_join_end(state.close_folder(&id));
        // The key this PC had for a folder of that id, in another vault, comes back.
        joined.undo(&state.devices());
        note_join_end(remove_place(&place));
        note_join_end(keep_relays(state, &root, &Relays::Public));
    }
    made
}

impl Join {
    const fn is_attempt(&self, wanted: u64) -> bool {
        matches!(self, Self::Waiting { attempt, .. } if *attempt == wanted)
    }

    fn status(&self) -> JoinStatus {
        match self {
            Self::Idle => JoinStatus::Idle,
            Self::Waiting { .. } => JoinStatus::Waiting,
            Self::Arrived(_) => JoinStatus::Arrived,
            Self::Joined => JoinStatus::Joined,
            Self::Failed(reason) => JoinStatus::Failed {
                reason: reason.clone(),
            },
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub(super) enum JoinStatus {
    Idle,
    Waiting,
    Arrived,
    Joined,
    Failed { reason: String },
}

pub(super) async fn join_status(
    State(state): State<AppState>,
) -> Result<Json<JoinStatus>, ApiError> {
    // The slot is held while files are written.
    Ok(Json(blocking(move || Ok(joining(&state)?.status())).await?))
}

/// Stops the join, unless this device has its vault already: the answer tells which.
pub(super) async fn cancel_join(
    State(state): State<AppState>,
) -> Result<Json<JoinStatus>, ApiError> {
    Ok(Json(stop_join(&state).await?))
}

/// Forgets how the last join ended too, once it told.
async fn stop_join(state: &AppState) -> Result<JoinStatus, ApiError> {
    let state: AppState = state.clone();
    blocking(move || {
        let mut slot: MutexGuard<'_, Join> = joining(&state)?;
        state.0.join_attempts.fetch_add(1, Ordering::Relaxed);
        let ended: Join = std::mem::take(&mut *slot);
        match &ended {
            Join::Waiting { task, .. } => {
                task.abort();
                Ok(JoinStatus::Idle)
            }
            // Dropped here, which tells the other device that this one left.
            Join::Arrived(_) => Ok(JoinStatus::Idle),
            _ => Ok(ended.status()),
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    const HALF: Transfer = Transfer {
        files_left: 1,
        bytes_total: 100,
        bytes_left: 50,
    };

    #[test]
    fn what_a_vault_and_its_folders_receive_adds_up_without_what_is_whole() {
        let progress = |receiving: Transfer, fetching: usize| Progress {
            receiving,
            fetching,
            ..Progress::default()
        };
        let whole: Transfer = Transfer {
            files_left: 0,
            bytes_total: 900,
            bytes_left: 0,
        };
        let waiting: [Progress; 2] = [progress(HALF, 0), progress(whole, 1)];
        let under_way: [Progress; 2] = [progress(HALF, 0), progress(HALF, 1)];
        assert_eq!(
            receiving(&waiting),
            TransferStatus {
                active: false,
                transfer: HALF,
            }
        );
        assert_eq!(
            receiving(&under_way),
            TransferStatus {
                active: true,
                transfer: [HALF, HALF].into_iter().sum(),
            }
        );
    }

    #[test]
    fn what_every_device_waits_for_adds_up() -> Result<(), &'static str> {
        let device = |digit: &str| DeviceId::try_from(digit.repeat(64)).map_err(|_| "not an id");
        let progress: Progress = Progress {
            sending: [(device("a")?, HALF), (device("b")?, HALF)].into(),
            ..Progress::default()
        };
        assert_eq!(
            sending(&[progress, Progress::default()]),
            TransferStatus {
                active: true,
                transfer: [HALF, HALF].into_iter().sum(),
            }
        );
        assert!(!sending(&[]).active);
        Ok(())
    }
}
