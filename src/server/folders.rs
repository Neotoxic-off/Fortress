//! Shared folders: each is a vault of its own inside the vault, opened with it and locked with it,
//! and on the network on its own. Requests about one of them name it (`Scoped`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard, Weak};

use axum::Json;
use axum::extract::{FromRequestParts, OptionalFromRequestParts, Path, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use serde::{Deserialize, Serialize};

use super::devices::{PairingStatus, told};
use super::syncing::SyncState;
use super::{ApiError, AppState, Shared, VaultGuards, blocking, internal, new_vault};
use fortress_core::copier::CopyJob;
use fortress_core::importer::ImportProgress;
use fortress_core::index::{NodeId, validate_name};
use fortress_core::journal;
use fortress_core::oplog::{DeviceId, Role, Standing, VaultId};
use fortress_core::task::Task;
use fortress_core::vault::{
    BackupTarget, Deed, KnownDevice, OlderCopy, SHARED_KDF, Share, SharedFolder, Vault, VaultError,
    forget_shared, new_share_secret, share_location,
};
use fortress_sync::{EndpointAddr, Progress};

/// Each open folder is on the network on its own.
const MOST_FOLDERS: usize = 20;

const TOO_MANY: &str = "This vault takes part in 20 shared folders, the most it can.";
const NOT_OPEN: &str = "That shared folder is not open.";
const NOT_HERE: &str = "That shared folder is not on this device.";
const NOT_READY: &str = "This folder cannot let people in now.";
const LAST_OWNER: &str =
    "Remove the other people first: without you, nobody could manage this folder.";

/// A shared folder while the vault it is in is open.
pub(super) struct OpenFolder {
    id: VaultId,
    vault: Arc<Vault>,
    sync: SyncState,
    /// As in its `Share`: tells its record from those of the user's other PCs.
    device: DeviceId,
}

/// The shared folders of the open vault.
#[derive(Default)]
pub(super) struct Folders {
    open: RwLock<BTreeMap<VaultId, Arc<OpenFolder>>>,
    /// Held while one is opened, made or removed, so none is opened twice.
    changing: Mutex<()>,
}

/// The user in a folder they just joined.
pub(super) struct Newcomer {
    /// What the others see them as.
    pub me: String,
    /// Where the PC that let them in is, for the first sync.
    pub host: EndpointAddr,
}

/// The app, and the shared folder a request or a task is about, without keeping either alive.
pub(super) struct WeakState(Weak<Shared>, Option<Weak<OpenFolder>>);

impl WeakState {
    pub fn upgrade(&self) -> Option<AppState> {
        let app: Arc<Shared> = self.0.upgrade()?;
        match &self.1 {
            None => Some(AppState(app, None)),
            Some(folder) => Some(AppState(app, Some(folder.upgrade()?))),
        }
    }
}

/// The app as a request sees it: about the shared folder its path names, else about the vault.
pub(super) struct Scoped(pub AppState);

#[derive(Deserialize)]
struct FolderPath {
    #[serde(default)]
    folder: Option<VaultId>,
}

impl FromRequestParts<AppState> for Scoped {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let path: Option<Path<FolderPath>> = <Path<FolderPath> as OptionalFromRequestParts<
            AppState,
        >>::from_request_parts(parts, state)
        .await
        .map_err(|_| rejected(NOT_OPEN))?;
        match path.and_then(|Path(path)| path.folder) {
            None => Ok(Self(state.clone())),
            Some(id) => Ok(Self(state.folder(&id)?)),
        }
    }
}

fn rejected(reason: &str) -> ApiError {
    ApiError(VaultError::Rejected(reason.to_owned()))
}

/// The shared folder in `share_root` of a vault, as this app opens every vault.
fn folder_vault(state: &AppState, home: &Vault, id: &VaultId, name: Option<String>) -> Vault {
    let guards: &VaultGuards = &state.0.vault_guards;
    let vault: Vault = new_vault(
        home.share_root(id),
        SHARED_KDF,
        &state.0.devices_folder,
        guards,
    );
    match name {
        Some(name) => vault.with_device_name(name),
        None => vault,
    }
}

impl AppState {
    /// The app about the vault itself.
    pub(super) fn home(&self) -> Self {
        Self(Arc::clone(&self.0), None)
    }

    pub(super) fn downgrade(&self) -> WeakState {
        WeakState(Arc::downgrade(&self.0), self.1.as_ref().map(Arc::downgrade))
    }

    pub(super) const fn is_about_a_folder(&self) -> bool {
        self.1.is_some()
    }

    /// The sync of what this is about.
    pub(super) fn sync(&self) -> &SyncState {
        self.1.as_ref().map_or(&self.0.sync, |folder| &folder.sync)
    }

    pub(super) fn scoped_vault(&self) -> Option<Arc<Vault>> {
        self.1.as_ref().map(|folder| Arc::clone(&folder.vault))
    }

    fn open_folders(
        &self,
    ) -> Result<RwLockReadGuard<'_, BTreeMap<VaultId, Arc<OpenFolder>>>, ApiError> {
        self.0
            .folders
            .open
            .read()
            .map_err(|_| internal("shared folders lock poisoned"))
    }

    fn open_folders_mut(
        &self,
    ) -> Result<RwLockWriteGuard<'_, BTreeMap<VaultId, Arc<OpenFolder>>>, ApiError> {
        self.0
            .folders
            .open
            .write()
            .map_err(|_| internal("shared folders lock poisoned"))
    }

    fn folders_change(&self) -> Result<MutexGuard<'_, ()>, ApiError> {
        self.0
            .folders
            .changing
            .lock()
            .map_err(|_| internal("shared folders change lock poisoned"))
    }

    /// The app about the open shared folder `id`.
    pub(super) fn folder(&self, id: &VaultId) -> Result<Self, ApiError> {
        let open: Option<Arc<OpenFolder>> = self.open_folders()?.get(id).cloned();
        match open {
            Some(folder) => Ok(Self(Arc::clone(&self.0), Some(folder))),
            None => Err(rejected(NOT_OPEN)),
        }
    }

    /// The app about each open shared folder.
    pub(super) fn each_folder(&self) -> Result<Vec<Self>, ApiError> {
        Ok(self
            .open_folders()?
            .values()
            .map(|folder| Self(Arc::clone(&self.0), Some(Arc::clone(folder))))
            .collect())
    }

    /// Locks every shared folder and takes it off the network. Call it once the vault is locked:
    /// one being opened then sees the lock, and closes itself.
    pub(super) fn close_folders(&self) -> Result<(), ApiError> {
        let open: BTreeMap<VaultId, Arc<OpenFolder>> =
            std::mem::take(&mut *self.open_folders_mut()?);
        // Every one, even when one fails: no key may stay in memory.
        open.into_values()
            .map(|folder| self.close(folder))
            .fold(Ok(()), Result::and)
    }

    fn close(&self, folder: Arc<OpenFolder>) -> Result<(), ApiError> {
        let locked: Result<(), VaultError> = folder.vault.lock();
        Self(Arc::clone(&self.0), Some(folder)).stop_sync()?;
        Ok(locked?)
    }

    pub(super) fn close_folder(&self, id: &VaultId) -> Result<(), ApiError> {
        let folder: Option<Arc<OpenFolder>> = self.open_folders_mut()?.remove(id);
        folder.map_or(Ok(()), |folder| self.close(folder))
    }

    /// Opens every shared folder that is on this PC, without making the caller wait or fail.
    pub(super) fn open_folders_soon(&self) {
        let state: Self = self.home();
        tokio::task::spawn_blocking(move || {
            if let Err(error) = state.list_folders() {
                journal::error(&format!("shared folders were not opened: {}", error.0));
            }
        });
    }

    /// The shared folder `id`, opened unless it is.
    fn open_folder(
        &self,
        home: &Vault,
        shares: &[Share],
        id: &VaultId,
        older: OlderCopy,
    ) -> Result<Self, ApiError> {
        let _one: MutexGuard<'_, ()> = self.folders_change()?;
        if let Ok(open) = self.folder(id) {
            return Ok(open);
        }
        let vault: Arc<Vault> = Arc::new(folder_vault(self, home, id, None));
        let device: DeviceId = unlock(
            &vault,
            shares.iter().filter(|share| share.folder == *id),
            older,
        )?;
        let sync: SyncState = SyncState::new(self.0.sync.fixed_relays.clone());
        self.show_folder(
            home,
            OpenFolder {
                id: *id,
                vault,
                sync,
                device,
            },
        )
    }

    /// Keeps `folder` open and in sync, unless `home` was locked meanwhile.
    fn show_folder(&self, home: &Vault, folder: OpenFolder) -> Result<Self, ApiError> {
        let (id, folder): (VaultId, Arc<OpenFolder>) = (folder.id, Arc::new(folder));
        self.open_folders_mut()?.insert(id, Arc::clone(&folder));
        if !home.is_unlocked()? {
            self.close_folder(&id)?;
            return Err(ApiError(VaultError::Locked));
        }
        let state: Self = Self(Arc::clone(&self.0), Some(folder));
        state.start_sync_soon();
        Ok(state)
    }

    /// Every shared folder of this PC, each opened when it is not yet.
    fn list_folders(&self) -> Result<Vec<FolderRow>, ApiError> {
        let home: Arc<Vault> = self.home().vault()?;
        let shares: Vec<Share> = home.shares()?;
        let names: BTreeMap<VaultId, &str> = shares
            .iter()
            .map(|share| (share.folder, share.name.as_str()))
            .collect();
        let mut rows: Vec<FolderRow> = names
            .into_iter()
            .filter_map(|(id, name)| {
                let state: FolderState = self.state_of(&home, &shares, &id)?;
                Some(FolderRow::new(id, name, state))
            })
            .collect();
        rows.sort_by_cached_key(|row| row.name.to_lowercase());
        Ok(rows)
    }

    /// `None` for a folder only another PC of the user takes part in.
    fn state_of(&self, home: &Vault, shares: &[Share], id: &VaultId) -> Option<FolderState> {
        if !Vault::exists_at(&home.share_root(id)) {
            return self.devices().knows(id).then_some(FolderState::Missing);
        }
        let opened: Result<FolderState, ApiError> = self
            .open_folder(home, shares, id, OlderCopy::Refuse)
            .and_then(|folder| folder.open_state());
        Some(opened.unwrap_or_else(|ApiError(error)| match error {
            VaultError::OlderCopy(_) => FolderState::Older {
                reason: error.to_string(),
            },
            error => FolderState::Failed {
                reason: ApiError(error).reason(),
            },
        }))
    }

    fn open_state(&self) -> Result<FolderState, ApiError> {
        let SharedFolder { name, role, .. } = self.vault()?.shared_folder()?;
        let node: Option<Arc<fortress_sync::SyncNode>> = self.sync_node()?;
        let progress: Progress = node.as_ref().map_or_default(|node| node.progress());
        Ok(FolderState::Open {
            title: name,
            role,
            arrivals: progress.arrivals,
            files_left: progress.receiving.files_left,
            syncing: progress.fetching > 0,
            pairing: node.map_or(PairingStatus::Idle, |node| node.pairing().into()),
        })
    }

    /// Copies each shared folder beside the backup of the vault at `target`. One that cannot be
    /// is listed in `task`, and the others go on.
    pub(super) fn back_up_folders(&self, target: &BackupTarget, task: &Task) -> anyhow::Result<()> {
        for row in self.list_folders().map_err(VaultError::from)? {
            let copied: Result<(), String> = self
                .folder(&row.id)
                .map_err(|_| NOT_OPEN.to_owned())
                .and_then(|folder| folder.back_up_into(target, task));
            if let Err(reason) = copied {
                task.fail(&row.name, &reason)?;
            }
        }
        Ok(())
    }

    fn back_up_into(&self, target: &BackupTarget, task: &Task) -> Result<(), String> {
        let vault: Arc<Vault> = self.vault().map_err(|error| error.reason())?;
        let id: VaultId = vault
            .shared_folder()
            .map_err(|error| ApiError(error).reason())?
            .id;
        let location: PathBuf = share_location(target.root(), &id);
        fs::create_dir_all(&location).map_err(|error| error.to_string())?;
        let place: BackupTarget = vault
            .backup_target(&location)
            .map_err(|error| ApiError(error).reason())?;
        vault
            .back_up(&place, task)
            .map_err(|error| format!("{error:#}"))
    }

    /// Refused once the vault takes part in as many folders as it can.
    pub(super) fn require_room_for_a_folder(&self) -> Result<(), ApiError> {
        if self.list_folders()?.len() < MOST_FOLDERS {
            Ok(())
        } else {
            Err(rejected(TOO_MANY))
        }
    }

    /// Keeps in the vault how a new folder opens, then opens it. A folder that no record names
    /// could never be opened again.
    pub(super) fn keep_folder(
        &self,
        share: &Share,
        newcomer: Option<Newcomer>,
    ) -> Result<(), ApiError> {
        let home: Arc<Vault> = self.home().vault()?;
        // Before the record is there: a listing would open the folder too.
        let _one: MutexGuard<'_, ()> = self.folders_change()?;
        home.keep_share(share)?;
        let opened: Result<(), ApiError> = self.open_kept(&home, share, newcomer);
        if opened.is_err()
            && let Err(error) = home.forget_share(&share.folder, &share.device)
        {
            journal::error(&format!("a shared folder stays listed: {error}"));
        }
        opened
    }

    fn open_kept(
        &self,
        home: &Vault,
        share: &Share,
        newcomer: Option<Newcomer>,
    ) -> Result<(), ApiError> {
        let vault: Arc<Vault> = Arc::new(folder_vault(self, home, &share.folder, None));
        vault.unlock(share.secret.as_str())?;
        let sync: SyncState = SyncState::new(self.0.sync.fixed_relays.clone());
        if let Some(Newcomer { me, host }) = newcomer {
            vault.rename_this_device(&me)?;
            sync.start_from(host)?;
        }
        self.show_folder(
            home,
            OpenFolder {
                id: share.folder,
                vault,
                sync,
                device: share.device.clone(),
            },
        )
        .map(drop)
    }
}

/// Opens `vault` with the one of `shares` that fits, and returns its device: two PCs of the user
/// may each have a copy of the folder, with a secret of its own.
fn unlock<'a>(
    vault: &Vault,
    shares: impl Iterator<Item = &'a Share>,
    older: OlderCopy,
) -> Result<DeviceId, VaultError> {
    let mut refused: VaultError = VaultError::WrongPassword;
    for share in shares {
        match vault.unlock_with(share.secret.as_str(), older) {
            Ok(()) => return Ok(share.device.clone()),
            Err(VaultError::WrongPassword) => {}
            Err(error) => refused = error,
        }
    }
    Err(refused)
}

#[derive(Serialize)]
pub(super) struct FolderRow {
    id: VaultId,
    name: String,
    #[serde(flatten)]
    state: FolderState,
}

impl FolderRow {
    fn new(id: VaultId, kept_name: &str, state: FolderState) -> Self {
        let name: String = match &state {
            FolderState::Open {
                title: Some(title), ..
            } => title.clone(),
            _ => kept_name.to_owned(),
        };
        Self { id, name, state }
    }
}

#[derive(Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum FolderState {
    Open {
        #[serde(skip)]
        title: Option<String>,
        /// What the user may do; null once removed from the folder.
        role: Option<Role>,
        arrivals: u64,
        files_left: u64,
        syncing: bool,
        pairing: PairingStatus,
    },
    /// This copy is older than the one this PC last saw.
    Older {
        reason: String,
    },
    /// Its files are gone from the vault folder.
    Missing,
    Failed {
        reason: String,
    },
}

/// The page asks every few seconds while there is a shared folder.
pub(super) async fn list_folders(
    State(state): State<AppState>,
) -> Result<Json<Vec<FolderRow>>, ApiError> {
    Ok(Json(blocking(move || Ok(state.list_folders()?)).await?))
}

#[derive(Deserialize)]
pub(super) struct NewFolder {
    name: String,
    /// What the others see the user as.
    me: String,
}

#[derive(Serialize)]
pub(super) struct MadeFolder {
    id: VaultId,
}

pub(super) async fn create_folder(
    State(state): State<AppState>,
    Json(request): Json<NewFolder>,
) -> Result<Json<MadeFolder>, ApiError> {
    let id: VaultId = blocking(move || Ok(state.make_folder(&request)?)).await?;
    Ok(Json(MadeFolder { id }))
}

impl AppState {
    fn make_folder(&self, request: &NewFolder) -> Result<VaultId, ApiError> {
        self.require_room_for_a_folder()?;
        validate_name(&request.name).map_err(VaultError::from)?;
        let home: Arc<Vault> = self.home().vault()?;
        let (id, secret) = (VaultId::generate()?, new_share_secret()?);
        let vault: Vault = folder_vault(self, &home, &id, Some(request.me.trim().to_owned()));
        let made: Result<(), ApiError> = vault
            .create_shared(id, secret.as_str(), &request.name)
            .and_then(|()| self.devices().load(&id).map_err(VaultError::from))
            .map_err(ApiError)
            .and_then(|device| device.ok_or_else(|| internal("the new folder has no device")))
            .and_then(|device| {
                let share: Share = Share::new(id, device.id(), secret, request.name.clone());
                self.keep_folder(&share, None)
            });
        if made.is_err() {
            self.drop_folder(&home, &id);
        }
        made.map(|()| id)
    }

    /// Takes what is left of a folder that could not be made or joined away.
    pub(super) fn drop_folder(&self, home: &Vault, id: &VaultId) {
        let dropped: Result<(), ApiError> = self.close_folder(id).and_then(|()| {
            Ok(forget_shared(
                &share_location(home.root(), id),
                &self.devices(),
                id,
            )?)
        });
        if let Err(error) = dropped {
            journal::error(&format!("a shared folder was not removed: {}", error.0));
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Person {
    id: DeviceId,
    name: Option<String>,
    /// Null for someone who was removed.
    role: Option<Role>,
    is_me: bool,
    /// Made the folder: owns it for good, and alone names other owners.
    is_founder: bool,
}

impl From<KnownDevice> for Person {
    fn from(device: KnownDevice) -> Self {
        Self {
            id: device.id,
            name: device.name,
            role: device.role,
            is_me: device.is_this_one,
            is_founder: device.standing == Standing::Creator,
        }
    }
}

pub(super) async fn people(Scoped(state): Scoped) -> Result<Json<Vec<Person>>, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    let known: Vec<KnownDevice> = blocking(move || vault.known_devices()).await?;
    Ok(Json(known.into_iter().map(Person::from).collect()))
}

/// What people did in the folder, newest first.
pub(super) async fn activity(Scoped(state): Scoped) -> Result<Json<Vec<Deed>>, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    Ok(Json(blocking(move || vault.activity()).await?))
}

#[derive(Deserialize)]
pub(super) struct InviteRequest {
    role: Role,
}

#[derive(Serialize)]
pub(super) struct Invitation {
    code: String,
}

/// Makes the invitation one person joins with; one given before stops working.
pub(super) async fn invite(
    Scoped(state): Scoped,
    Json(request): Json<InviteRequest>,
) -> Result<Json<Invitation>, ApiError> {
    match state.invite(request.role).await? {
        Some(Ok(code)) => Ok(Json(Invitation { code })),
        Some(Err(error)) => {
            state.leave_if_alone().await?;
            Err(told(error))
        }
        None => Err(rejected(NOT_READY)),
    }
}

#[derive(Deserialize)]
pub(super) struct RoleChange {
    id: DeviceId,
    /// Null removes the person.
    role: Option<Role>,
}

pub(super) async fn change_role(
    Scoped(state): Scoped,
    Json(change): Json<RoleChange>,
) -> Result<StatusCode, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    blocking(move || match change.role {
        Some(role) => vault.grant(&change.id, role),
        None => vault.remove_member(&change.id),
    })
    .await?;
    // The others learn it now, not at the next round.
    state.sync_now()?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct NameChange {
    name: String,
}

pub(super) async fn rename_folder(
    Scoped(state): Scoped,
    Json(change): Json<NameChange>,
) -> Result<StatusCode, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    blocking(move || vault.rename_shared_folder(&change.name)).await?;
    state.sync_now()?;
    Ok(StatusCode::NO_CONTENT)
}

/// Changes what the others see the user as.
pub(super) async fn rename_me(
    Scoped(state): Scoped,
    Json(change): Json<NameChange>,
) -> Result<StatusCode, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    blocking(move || vault.rename_this_device(&change.name)).await?;
    state.sync_now()?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct FolderChoice {
    id: VaultId,
}

/// Opens a folder older than this PC last saw, once the user was told and wants it anyway.
pub(super) async fn open_older(
    State(state): State<AppState>,
    Json(choice): Json<FolderChoice>,
) -> Result<StatusCode, ApiError> {
    blocking(move || {
        let home: Arc<Vault> = state.home().vault()?;
        let shares: Vec<Share> = home.shares()?;
        state.open_folder(&home, &shares, &choice.id, OlderCopy::Open)?;
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Removes a shared folder and its files from this PC; the others keep theirs.
pub(super) async fn leave_folder(
    State(state): State<AppState>,
    Json(choice): Json<FolderChoice>,
) -> Result<StatusCode, ApiError> {
    blocking(move || {
        let leaving: AppState = state.clone();
        state.while_idle(|| Ok(leaving.leave(&choice.id)?))
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

impl AppState {
    fn leave(&self, id: &VaultId) -> Result<(), ApiError> {
        let home: Arc<Vault> = self.home().vault()?;
        let shares: Vec<Share> = home.shares()?;
        let _one: MutexGuard<'_, ()> = self.folders_change()?;
        let open: Option<Arc<OpenFolder>> = self.open_folders()?.get(id).cloned();
        if let Some(folder) = &open {
            require_not_needed(&folder.vault)?;
        }
        let devices: BTreeSet<DeviceId> = match &open {
            Some(folder) => BTreeSet::from([folder.device.clone()]),
            // It does not open: the records whose device has its key on this PC.
            None => self.devices_here(&shares, id)?,
        };
        if devices.is_empty() {
            return Err(rejected(NOT_HERE));
        }
        self.close_folder(id)?;
        let place: PathBuf = share_location(home.root(), id);
        if place.try_exists().map_err(VaultError::from)? {
            // Gone first: files no record opens would only take room.
            fs::remove_dir_all(&place).map_err(VaultError::from)?;
        }
        for device in &devices {
            home.forget_share(id, device)?;
        }
        Ok(self.devices().forget(id).map_err(VaultError::from)?)
    }

    fn devices_here(&self, shares: &[Share], id: &VaultId) -> Result<BTreeSet<DeviceId>, ApiError> {
        let own: Option<DeviceId> = self
            .devices()
            .load(id)
            .map_err(VaultError::from)?
            .map(|device| device.id());
        Ok(shares
            .iter()
            .filter(|share| share.folder == *id && own.as_ref() == Some(&share.device))
            .map(|share| share.device.clone())
            .collect())
    }
}

/// The founder alone names owners: a folder with people in it needs them.
fn require_not_needed(vault: &Vault) -> Result<(), ApiError> {
    let known: Vec<KnownDevice> = vault.known_devices()?;
    let others: bool = known
        .iter()
        .any(|device| !device.is_this_one && device.role.is_some());
    let other_owner: bool = known
        .iter()
        .any(|device| !device.is_this_one && device.role == Some(Role::Owner));
    let is_owner: bool = known
        .iter()
        .any(|device| device.is_this_one && device.role == Some(Role::Owner));
    if is_owner && others && !other_owner {
        return Err(rejected(LAST_OWNER));
    }
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct CopyRequest {
    ids: Vec<NodeId>,
    /// Null is the vault itself.
    from: Option<VaultId>,
    to: Option<VaultId>,
    parent: Option<NodeId>,
}

/// Copies items between the vault and a shared folder, or between two of them.
pub(super) async fn copy_items(
    State(state): State<AppState>,
    Json(request): Json<CopyRequest>,
) -> Result<Json<ImportProgress>, ApiError> {
    let about = |id: Option<VaultId>| match id {
        Some(id) => state.folder(&id),
        None => Ok(state.clone()),
    };
    let from: Arc<Vault> = about(request.from)?.vault()?;
    let to: Arc<Vault> = about(request.to)?.vault()?;
    let job: CopyJob = CopyJob {
        items: from.export_plan(&request.ids)?,
        from,
        to,
        parent: request.parent,
    };
    state.start_job(|| state.0.copying.start(move |task| job.run(task)))?;
    Ok(Json(state.0.copying.progress()?))
}

pub(super) async fn copy_progress(
    State(state): State<AppState>,
) -> Result<Json<ImportProgress>, ApiError> {
    Ok(Json(state.0.copying.progress()?))
}
