//! Keeping the open vault in sync with its other devices. The vault is on the network only while
//! it is unlocked and has another device, or is being given one: a vault used on one PC never
//! reaches the network.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use tokio::runtime::Handle;
use tokio::sync::Notify;
use tokio::task::{AbortHandle, spawn_blocking};
use tokio::time::Instant;

use super::devices::computer_name;
use super::folders::WeakState;
use super::{ApiError, AppState, LocalNetwork, blocking, internal};
use fortress_core::journal;
use fortress_core::oplog::{DeviceId, Devices, Role};
use fortress_core::vault::{Vault, VaultError};
use fortress_sync::{Announced, EndpointAddr, Relays, SyncNode};

/// Between two syncs with the same device.
const ROUND: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });

/// What the app keeps of the sync.
#[derive(Default)]
pub(super) struct SyncState {
    /// Used in place of the relays of `config.json`: tests stay on this PC.
    pub fixed_relays: Option<Relays>,
    running: Mutex<Option<Running>>,
    /// Held while the vault goes on the network, so it does once, or leaves it for want of
    /// another device, so it never does under a code being made.
    starting: tokio::sync::Mutex<()>,
    /// Where the device that let this one in was, for the first sync.
    host: Mutex<Option<EndpointAddr>>,
}

/// The vault on the network; dropping it takes the vault off.
struct Running {
    node: Arc<SyncNode>,
    /// Told to sync with every device at once.
    now: Arc<Notify>,
    rounds: AbortHandle,
    runtime: Handle,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.rounds.abort();
        self.node.stop();
        let node: Arc<SyncNode> = Arc::clone(&self.node);
        self.runtime.spawn(async move { node.close().await });
    }
}

/// Whether a vault without another device goes on the network too.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Alone {
    StaysOff,
    GoesOn,
}

impl SyncState {
    pub fn new(fixed_relays: Option<Relays>) -> Self {
        Self {
            fixed_relays,
            ..Self::default()
        }
    }

    /// Remembers that the device at `host` let this one in.
    pub fn start_from(&self, host: EndpointAddr) -> Result<(), ApiError> {
        *self.host()? = Some(host);
        Ok(())
    }

    fn running(&self) -> Result<MutexGuard<'_, Option<Running>>, ApiError> {
        self.running
            .lock()
            .map_err(|_| internal("sync lock poisoned"))
    }

    fn host(&self) -> Result<MutexGuard<'_, Option<EndpointAddr>>, ApiError> {
        self.host
            .lock()
            .map_err(|_| internal("sync host lock poisoned"))
    }
}

impl AppState {
    /// The relays of the vault shown, the public ones while there is none. A shared folder has
    /// those its invitation named, else those of the vault it is in.
    pub(super) fn relays(&self) -> Result<Relays, ApiError> {
        if let Some(fixed) = &self.sync().fixed_relays {
            return Ok(fixed.clone());
        }
        let mut own: Option<String> = None;
        for vault in [self.vault(), self.home().vault()].into_iter().flatten() {
            if own.is_none() {
                own = self.0.config.sync_relay(vault.root())?;
            }
        }
        Ok(own.map_or(Relays::Public, Relays::Own))
    }

    /// The keys of this device, one for each vault.
    pub(super) fn devices(&self) -> Devices {
        let devices: Devices = Devices::new(self.0.devices_folder.clone());
        match &self.0.vault_guards.device_protector {
            Some(protector) => devices.with_protector(Arc::clone(protector)),
            None => devices,
        }
    }

    pub(super) fn sync_node(&self) -> Result<Option<Arc<SyncNode>>, ApiError> {
        Ok(self
            .sync()
            .running()?
            .as_ref()
            .map(|running| Arc::clone(&running.node)))
    }

    /// Syncs with every device now rather than at the next round.
    pub(super) fn sync_now(&self) -> Result<(), ApiError> {
        if let Some(running) = self.sync().running()?.as_ref() {
            running.now.notify_one();
        }
        Ok(())
    }

    /// Puts the open vault on the network, unless it is there or must stay off; returns its node
    /// when it is there.
    pub(super) async fn start_sync(&self, alone: Alone) -> Result<Option<Arc<SyncNode>>, ApiError> {
        let _one: tokio::sync::MutexGuard<'_, ()> = self.sync().starting.lock().await;
        self.start_alone(alone).await
    }

    /// A code another device can join with, on the network until it ends (`leave_if_alone`).
    pub(super) async fn invite(
        &self,
        role: Role,
    ) -> Result<Option<anyhow::Result<String>>, ApiError> {
        let _one: tokio::sync::MutexGuard<'_, ()> = self.sync().starting.lock().await;
        let Some(node) = self.start_alone(Alone::GoesOn).await? else {
            return Ok(None);
        };
        let code: anyhow::Result<String> = node.invite(role).await;
        // A folder is shared with people elsewhere: its invitation is only sent by the user.
        if let Ok(code) = &code
            && !self.is_about_a_folder()
        {
            self.announce(&node, code.clone()).await?;
        }
        Ok(Some(code))
    }

    /// Lets the PCs of the local network find `code`. It still works typed when they cannot.
    async fn announce(&self, node: &SyncNode, code: String) -> Result<(), ApiError> {
        let network: Arc<dyn LocalNetwork> = Arc::clone(&self.0.network);
        let name: String = computer_name(self);
        let announced: anyhow::Result<Announced> =
            blocking(move || Ok(network.announce(&name, &code))).await?;
        match announced {
            Ok(announced) => node.keep_announced(announced),
            Err(error) => journal::error(&format!("this device cannot be found nearby: {error:#}")),
        }
        Ok(())
    }

    /// A re-key gives the vault new logs. It leaves the shared folders as they are.
    fn is_rekeying(&self) -> Result<bool, ApiError> {
        Ok(!self.is_about_a_folder() && self.0.rekey.is_running()?)
    }

    /// `start_sync`, for who holds `starting`.
    async fn start_alone(&self, alone: Alone) -> Result<Option<Arc<SyncNode>>, ApiError> {
        if let Some(node) = self.sync_node()? {
            return Ok(Some(node));
        }
        let vault: Arc<Vault> = self.vault()?;
        let asked: Arc<Vault> = Arc::clone(&vault);
        if self.is_rekeying()? || !blocking(move || may_go_on(&asked, alone)).await? {
            return Ok(None);
        }
        let node: Arc<SyncNode> =
            Arc::new(SyncNode::open(Arc::clone(&vault), &self.relays()?).await?);
        if let Some(host) = self.sync().host()?.clone() {
            node.remember(host)?;
        }
        let now: Arc<Notify> = Arc::default();
        let rounds: AbortHandle = tokio::spawn(rounds(
            Arc::clone(&node),
            Arc::clone(&vault),
            Arc::clone(&now),
            self.downgrade(),
        ))
        .abort_handle();
        *self.sync().running()? = Some(Running {
            node: Arc::clone(&node),
            now,
            rounds,
            runtime: Handle::current(),
        });
        // A lock and a re-key stop the sync once they began: one of the two sees the other.
        if !vault.is_unlocked()? || self.is_rekeying()? {
            self.stop_sync()?;
            return Ok(None);
        }
        Ok(Some(node))
    }

    /// Like `start_sync`, without making the caller wait or fail: the vault works without it.
    pub(super) fn start_sync_soon(&self) {
        let state: Self = self.clone();
        tokio::spawn(async move {
            if let Err(error) = state.start_sync(Alone::StaysOff).await {
                journal::error(&format!("sync did not start: {}", error.0));
            }
        });
    }

    /// Takes the vault off the network at once.
    pub(super) fn stop_sync(&self) -> Result<(), ApiError> {
        let stopped: Option<Running> = self.sync().running()?.take();
        drop(stopped);
        Ok(())
    }

    /// Takes a vault that has no other device, and no code that may bring one, off the network.
    pub(super) async fn leave_if_alone(&self) -> Result<(), ApiError> {
        let _one: tokio::sync::MutexGuard<'_, ()> = self.sync().starting.lock().await;
        let Some(node) = self.sync_node()? else {
            return Ok(());
        };
        let vault: Arc<Vault> = self.vault()?;
        if !node.holds_code() && blocking(move || vault.sync_peers()).await?.is_empty() {
            self.stop_sync()?;
        }
        Ok(())
    }

    /// Makes the vault that `folder` will hold the one shown, locked.
    pub(super) fn show_joined(&self, root: PathBuf) -> Result<(), VaultError> {
        let vault: Arc<Vault> = Arc::new(self.vault_at(root));
        self.while_idle(|| self.switch_vault(vault))
    }
}

fn may_go_on(vault: &Vault, alone: Alone) -> Result<bool, VaultError> {
    if !vault.is_unlocked()? || !vault.is_upgraded()? || vault.rekey_pending()? {
        return Ok(false);
    }
    Ok(alone == Alone::GoesOn || !vault.sync_peers()?.is_empty())
}

/// Syncs with the other devices, over and over, each at its own pace: one that is slow or off
/// holds up no other. Of two devices the one with the smaller id connects, except in the first
/// round and when asked to sync now.
async fn rounds(node: Arc<SyncNode>, vault: Arc<Vault>, now: Arc<Notify>, app: WeakState) {
    let mut everyone: bool = true;
    let mut failures: HashMap<DeviceId, String> = HashMap::new();
    let mut busy: HashSet<DeviceId> = HashSet::new();
    let mut syncs = FuturesUnordered::new();
    loop {
        if everyone {
            node.exchange_now();
        }
        for peer in peers_to_call(&vault, everyone).await {
            if busy.insert(peer.clone()) {
                let node: Arc<SyncNode> = Arc::clone(&node);
                syncs.push(async move {
                    let failed: Option<String> = node
                        .sync_device(&peer)
                        .await
                        .err()
                        .map(|error| error.to_string());
                    (peer, failed)
                });
            }
        }
        let next: Instant = Instant::now() + ROUND;
        everyone = loop {
            tokio::select! {
                Some((peer, failed)) = syncs.next() => {
                    busy.remove(&peer);
                    note_failure(&mut failures, peer, failed);
                }
                () = now.notified() => break true,
                () = tokio::time::sleep_until(next) => break false,
            }
        };
        // A code may have ended without a device.
        let Some(app) = app.upgrade() else { return };
        if let Err(error) = app.leave_if_alone().await {
            journal::error(&format!("sync: {}", error.0));
        }
    }
}

/// The devices this one connects to now.
async fn peers_to_call(vault: &Arc<Vault>, everyone: bool) -> Vec<DeviceId> {
    let asked: Arc<Vault> = Arc::clone(vault);
    let known = spawn_blocking(move || Ok((asked.device_id()?, asked.sync_peers()?))).await;
    let Ok(Ok::<_, VaultError>((own, mut peers))) = known else {
        // Locked, or in the middle of a re-key: the next round asks again.
        return Vec::new();
    };
    peers.retain(|peer| everyone || own < *peer);
    peers
}

/// A device that is off fails every round: it is told once.
fn note_failure(failures: &mut HashMap<DeviceId, String>, peer: DeviceId, failed: Option<String>) {
    let Some(failure) = failed else {
        failures.remove(&peer);
        return;
    };
    if failures.get(&peer) != Some(&failure) {
        journal::error(&format!("sync with {}: {failure}", peer.as_str()));
        failures.insert(peer, failure);
    }
}
