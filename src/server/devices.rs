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

use super::syncing::Alone;
use super::{ApiError, AppState, COMPUTER_NAME, blocking, internal};
use fortress_core::config::vault_root;
use fortress_core::journal;
use fortress_core::oplog::{DeviceId, Standing};
use fortress_core::vault::{Joined, KnownDevice, Vault, VaultError};
use fortress_sync::{Arrived, Joining, LastSync, Pairing, Progress, Relays, SyncNode};

const NOT_ADDING: &str = "No device is being added.";
const NOT_READY: &str = "This vault cannot add devices now.";
const FOLDER_IN_USE: &str =
    "That folder holds a \u{201c}Fortress Vault\u{201d} folder already. Choose another one.";
const UNNAMED: &str = "Unnamed PC";
const JOIN_CANCELLED: &str = "Joining the vault was cancelled.";
const VAULT_OPEN: &str = "A vault is open on this PC now. Lock it, then use a new code.";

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
    Joined,
    Failed(String),
}

fn rejected(reason: &str) -> ApiError {
    ApiError(VaultError::Rejected(reason.to_owned()))
}

/// What the user is told of a failure of the network, which is worded for them; the cause goes
/// to the journal.
fn told(error: anyhow::Error) -> ApiError {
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
    /// This device created the vault, so it may add and remove others.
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
    Asking { name: String, number: String },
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
            Pairing::Asking { name, number } => Self::Asking { name, number },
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SyncStatus {
    /// The vault is on the network.
    on: bool,
    syncing: bool,
    /// Grows each time something arrived, so the page knows to list the files again.
    arrivals: u64,
    files_left: usize,
    last_syncs: Vec<DeviceSync>,
    pairing: PairingStatus,
}

/// Cheap: the page asks every few seconds.
pub(super) async fn sync_status(
    State(state): State<AppState>,
) -> Result<Json<SyncStatus>, ApiError> {
    let node: Option<Arc<SyncNode>> = state.sync_node()?;
    let progress: Progress = node.as_ref().map_or_default(|node| node.progress());
    Ok(Json(SyncStatus {
        on: node.is_some(),
        syncing: progress.fetching > 0,
        arrivals: progress.arrivals,
        files_left: progress.files_left,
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

pub(super) async fn sync_now(State(state): State<AppState>) -> Result<StatusCode, ApiError> {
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
    // Before the vault goes on the network for nothing.
    if !blocking(move || vault.is_creator()).await? {
        return Err(rejected(
            "Only the device that created the vault can add devices.",
        ));
    }
    match state.invite().await? {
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
    /// The one the user was shown, so the answer is about that device.
    number: String,
    accept: bool,
}

pub(super) async fn answer_pairing(
    State(state): State<AppState>,
    Json(answer): Json<PairingAnswer>,
) -> Result<StatusCode, ApiError> {
    let node: Arc<SyncNode> = state.sync_node()?.ok_or_else(|| rejected(NOT_ADDING))?;
    node.answer_pairing(&answer.number, answer.accept)
        .map_err(told)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Takes the code back, and the vault off the network when no other device needs it there.
pub(super) async fn cancel_pairing(State(state): State<AppState>) -> Result<StatusCode, ApiError> {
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
    let own: Option<String> = match relays {
        Relays::Own(address) => Some(address.clone()),
        _ => None,
    };
    Ok(state.0.config.choose_sync_relay(root, own)?)
}

fn joining(state: &AppState) -> Result<MutexGuard<'_, Join>, ApiError> {
    let slot: &Mutex<Join> = &state.0.join;
    slot.lock().map_err(|_| internal("join lock poisoned"))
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

/// Uses a code on this device, then waits in the background until the user confirmed `number` on
/// the device that gave it.
pub(super) async fn start_join(
    State(state): State<AppState>,
    Json(request): Json<JoinRequest>,
) -> Result<Json<JoinStarted>, ApiError> {
    stop_join(&state).await?;
    let attempt: u64 = state.0.join_attempts.load(Ordering::Relaxed);
    let location: PathBuf = PathBuf::from(request.location);
    super::session::require_granted(&state, &location)?;
    let root: PathBuf = vault_root(&location);
    let checked: PathBuf = root.clone();
    if blocking(move || Ok(checked.try_exists()?)).await? {
        return Err(rejected(FOLDER_IN_USE));
    }
    let relays: Relays = match &state.0.sync.fixed_relays {
        Some(fixed) => fixed.clone(),
        None => state.relays()?.for_code(&request.code).map_err(told)?,
    };
    let (tell, number): (NumberSender, oneshot::Receiver<_>) = oneshot::channel();
    let plan: JoinPlan = JoinPlan {
        code: request.code,
        root,
        relays,
    };
    begin_join(&state, attempt, plan, tell)?;
    let number: String = number.await.map_err(|_| rejected(JOIN_CANCELLED))??;
    Ok(Json(JoinStarted { number }))
}

type NumberSender = oneshot::Sender<Result<String, ApiError>>;

struct JoinPlan {
    code: String,
    root: PathBuf,
    relays: Relays,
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

/// Joins a vault from the code to the vault shown. A cancel stops it anywhere before the files
/// are written, and waits for them after.
async fn join(state: AppState, attempt: u64, plan: JoinPlan, tell: NumberSender) {
    let name: String = std::env::var(COMPUTER_NAME).unwrap_or_else(|_| UNNAMED.to_owned());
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
    let ending = blocking(move || {
        match received {
            Ok(arrived) => settle(&state, attempt, arrived, &plan)?,
            Err(error) => {
                end_attempt(&state, attempt, Join::Failed(told(error).0.to_string()))?;
            }
        }
        Ok(())
    });
    note_join_end(ending.await);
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

/// Makes the vault that arrived and shows it, unless the join was cancelled. The slot is held all
/// along, so a cancel comes before anything is written or once all is done.
fn settle(
    state: &AppState,
    attempt: u64,
    arrived: Arrived,
    plan: &JoinPlan,
) -> Result<(), ApiError> {
    let mut slot: MutexGuard<'_, Join> = joining(state)?;
    if !slot.is_attempt(attempt) {
        return Ok(());
    }
    *slot = match write_and_show(state, &arrived, plan) {
        Ok(()) => {
            arrived.keep();
            Join::Joined
        }
        Err(error) => Join::Failed(error.0.to_string()),
    };
    Ok(())
}

fn write_and_show(state: &AppState, arrived: &Arrived, plan: &JoinPlan) -> Result<(), ApiError> {
    // The user went on with another vault: it must not lock under their hands.
    if let Ok(vault) = state.vault()
        && vault.is_unlocked()?
    {
        return Err(rejected(VAULT_OPEN));
    }
    let joined: Joined = arrived.write(&plan.root, &state.devices()).map_err(told)?;
    let shown: Result<(), ApiError> = keep_relays(state, &plan.root, &plan.relays)
        .and_then(|()| Ok(state.show_joined(plan.root.clone())?))
        .and_then(|()| state.remember_host(arrived.host().clone()));
    if shown.is_err() {
        joined.undo(&state.devices());
        note_join_end(keep_relays(state, &plan.root, &Relays::Public));
    }
    shown
}

impl Join {
    const fn is_attempt(&self, wanted: u64) -> bool {
        matches!(self, Self::Waiting { attempt, .. } if *attempt == wanted)
    }

    fn status(&self) -> JoinStatus {
        match self {
            Self::Idle => JoinStatus::Idle,
            Self::Waiting { .. } => JoinStatus::Waiting,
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
        if let Join::Waiting { task, .. } = &ended {
            task.abort();
            return Ok(JoinStatus::Idle);
        }
        Ok(ended.status())
    })
    .await
}
