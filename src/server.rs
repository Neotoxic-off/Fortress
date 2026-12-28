//! The local HTTP API the window talks to. It listens on 127.0.0.1 only and
//! answers only requests that carry the session cookie handed to the window.

mod devices;
mod error;
mod explorer;
mod files;
mod folders;
mod logins;
mod marks;
mod nodes;
mod preferences;
mod reauth;
mod recent;
mod session;
mod sharing;
mod showing;
mod syncing;
mod transfer;
mod update;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LockResult, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use axum::Router;
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodRouter, get, post};

use crate::explorer::ExplorerMenu;
use crate::grants::Grants;
use crate::handoff::Handoffs;
use crate::secrets::SecretClipboard;
use fortress_core::config::{ConfigStore, Look, Preferences, Protection};
use fortress_core::crypto::KdfParams;
use fortress_core::exporter::Exporter;
use fortress_core::importer::Importer;
use fortress_core::index::NodeId;
use fortress_core::journal;
use fortress_core::oplog::SecretProtector;
use fortress_core::task::Task;
use fortress_core::vault::{KeyMemory, RollbackRecords, Vault, VaultError};
use zeroize::Zeroizing;

use devices::Join;
pub use devices::{LocalNetwork, NearbyPc};
use error::{ApiError, blocking, internal};
use folders::{Folders, OpenFolder};
pub use fortress_sync::Announced;
use fortress_sync::Relays;
pub use reauth::Hello;
pub use session::{PickMode, Picker};
use syncing::SyncState;
pub use update::Updater;

/// Where `WebView2` keeps crash dumps inside its user data folder.
const CRASH_REPORTS: [&str; 3] = ["EBWebView", "Crashpad", "reports"];
const SESSION_COOKIE: &str = "fortress_session";
const LAUNCH_PATH: &str = "/launch";
const MAX_THUMBNAIL_UPLOAD: usize = 4 * 1024 * 1024;
const PAGE_POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' blob:; media-src 'self'; connect-src 'self'; frame-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
const INDEX_HTML: &str = include_str!("../web/index.html");
const HTML_TAG: &str = "<html lang=\"en\">";
/// The app version and the commit it was built from, shown on the lock screen and in Settings.
const VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (",
    env!("FORTRESS_COMMIT"),
    ")"
);
const FAVICON: &str = include_str!("../assets/logo.svg");
const JAVASCRIPT: &str = "text/javascript; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
/// Past the auto-lock delay, so the page's own timer and its heartbeat always act first.
const ABANDON_GRACE: Duration = Duration::from_mins(1);
const ABANDON_CHECK: Duration = Duration::from_secs(15);

/// The pictures of the animated backgrounds: name, type and content.
const ARTWORK: &[(&str, &str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/artwork.rs"));

/// Files embedded from one folder, each served only under its own name.
macro_rules! assets {
    ($folder:literal: $($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!($folder, $name)))),*]
    };
}

/// The compiled UI modules (`npm run build` writes them to web/dist).
const SCRIPTS: &[(&str, &str)] = assets!(
    "../web/dist/":
    "activity.js",
    "api.js",
    "art.js",
    "aurora.js",
    "blocks.js",
    "browser.js",
    "clipboard.js",
    "codeentry.js",
    "csv.js",
    "devices.js",
    "devicespanel.js",
    "dialogs.js",
    "documents.js",
    "dom.js",
    "drag.js",
    "drawing.js",
    "explorer.js",
    "folderdialogs.js",
    "grid.js",
    "idle.js",
    "imports.js",
    "joining.js",
    "logindialog.js",
    "logins.js",
    "look.js",
    "mail.js",
    "main.js",
    "markdown.js",
    "menu.js",
    "marks.js",
    "model.js",
    "navigation.js",
    "office.js",
    "onboarding.js",
    "onedrive.js",
    "pairing.js",
    "palette.js",
    "panes.js",
    "password.js",
    "passwords.js",
    "people.js",
    "phone.js",
    "photos.js",
    "preferences.js",
    "reauth.js",
    "recent.js",
    "recovery.js",
    "remaining.js",
    "renamedevice.js",
    "scenes.js",
    "schema.js",
    "sections.js",
    "security.js",
    "search.js",
    "settings.js",
    "share.js",
    "shared.js",
    "sharedfolders.js",
    "sheets.js",
    "shortcuts.js",
    "sidebar.js",
    "sort.js",
    "space.js",
    "sprites.js",
    "stage.js",
    "syncnotice.js",
    "syncprogress.js",
    "syncwatch.js",
    "tagsdialog.js",
    "theme.js",
    "titlebar.js",
    "thumbs.js",
    "toast.js",
    "vaultcare.js",
    "undo.js",
    "updates.js",
    "upgrade.js",
    "version.js",
    "viewer.js",
    "xml.js",
    "zip.js",
    "zoom.js",
);

/// The stylesheets, in cascade order: index.html links them in this order.
const STYLES: &[(&str, &str)] = assets!(
    "../web/css/":
    "tokens.css",
    "themes.css",
    "look.css",
    "base.css",
    "lock.css",
    "layout.css",
    "browser.css",
    "dialogs.css",
    "progress.css",
    "viewer.css",
    "motion.css",
    "list.css",
    "art.css",
    "settings.css",
    "browsing.css",
    "safety.css",
    "passwords.css",
    "shared.css",
    "titlebar.css",
    "phone.css",
);

/// Applies screen-capture protection to the window, from any thread.
pub type ProtectWindow = Box<dyn Fn(bool) + Send + Sync>;
/// The time since the user last touched keyboard, mouse or touch anywhere in the Windows
/// session; `None` when it cannot be told.
pub type InputIdle = Box<dyn Fn() -> Option<Duration> + Send + Sync>;
/// The current instant, injected so tests can move time.
pub type Clock = Box<dyn Fn() -> Instant + Send + Sync>;

/// What the app hands each vault it opens so the OS guards its secrets.
#[derive(Clone, Default)]
pub struct VaultGuards {
    /// Seals this device's keys for vaults of format 2.
    pub device_protector: Option<Arc<dyn SecretProtector>>,
    /// Keeps the key of the unlocked vault out of the page file.
    pub key_memory: Option<Arc<dyn KeyMemory>>,
    /// Where this machine records the generations it saw of each vault's files, sealed with
    /// `device_protector` when there is one, to tell when a vault was put back to an older copy.
    pub generations_folder: Option<PathBuf>,
    /// What this device is called on the screens of the others.
    pub device_name: Option<String>,
}

/// The system the app runs on: the page lays itself out for a phone on Android.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Android,
}

pub struct Settings {
    pub token: String,
    pub host: String,
    pub config: ConfigStore,
    pub default_location: PathBuf,
    pub kdf: KdfParams,
    /// Where this device keeps its key for each vault of format 2.
    pub devices_folder: PathBuf,
    pub vault_guards: VaultGuards,
    pub vault_path: Option<PathBuf>,
    pub platform: Platform,
    pub picker: Arc<dyn Picker>,
    pub preferences: Preferences,
    pub grants: Grants,
    pub handoffs: Handoffs,
    pub explorer_menu: ExplorerMenu,
    /// Started from a menu entry although the setting is off: the page says so.
    pub menu_is_off: bool,
    pub protect_window: ProtectWindow,
    /// Where `OneDrive` syncs on this PC, so the page can warn about a vault or import there.
    pub one_drive_folders: Vec<String>,
    /// Windows Recent, whose shortcuts to erased originals the page offers to remove.
    pub recent_folder: Option<PathBuf>,
    /// The `WebView2` user data folder: a crash dump written there goes when the vault locks.
    pub webview_folder: PathBuf,
    pub updater: Updater,
    pub input_idle: InputIdle,
    /// Times the grace of a confirmation that it is still the user.
    pub clock: Clock,
    pub hello: Arc<dyn Hello>,
    pub clipboard: Arc<dyn SecretClipboard>,
    pub network: Arc<dyn LocalNetwork>,
    /// In place of the relays the user chose, for tests.
    pub fixed_relays: Option<Relays>,
}

struct Shared {
    token: String,
    host: String,
    config: ConfigStore,
    default_location: PathBuf,
    kdf: KdfParams,
    devices_folder: PathBuf,
    vault_guards: VaultGuards,
    vault: RwLock<Option<Arc<Vault>>>,
    platform: Platform,
    picker: Arc<dyn Picker>,
    preferences: RwLock<Preferences>,
    grants: Grants,
    handoffs: Handoffs,
    explorer_menu: ExplorerMenu,
    menu_is_off: bool,
    importer: Importer,
    exporter: Exporter,
    checker: Task,
    backup: Task,
    repair: Task,
    rekey: Task,
    /// Sealing or opening a share package.
    sharing: Task,
    protect_window: ProtectWindow,
    one_drive_folders: Vec<String>,
    recent_folder: Option<PathBuf>,
    webview_folder: PathBuf,
    updater: Arc<Updater>,
    input_idle: InputIdle,
    clock: Clock,
    hello: Arc<dyn Hello>,
    clipboard: Arc<dyn SecretClipboard>,
    /// The number of the last secret copied, until it is taken back.
    copied: Mutex<Option<u32>>,
    network: Arc<dyn LocalNetwork>,
    /// What imports took since the vault was unlocked: shortcuts to these may be removed.
    imported_sources: Mutex<Vec<PathBuf>>,
    /// The recovery key a finished re-key made, until the page takes it.
    rekey_recovery_key: Mutex<Option<Zeroizing<String>>>,
    /// The only files the window may see until the vault locks; empty when it may see them all.
    shown: RwLock<Vec<NodeId>>,
    /// Held while a job checks that it may start and starts, so two never both pass.
    job_start: Mutex<()>,
    /// When the window last made an authenticated request.
    last_request: Mutex<Instant>,
    /// When the page last said media was playing, which counts as the user being there.
    last_media: Mutex<Instant>,
    /// Until when the user's last confirmation that it is them holds.
    reauth_until: Mutex<Option<Instant>>,
    /// The user left the PC while a job kept the vault open: it locks once the job ends.
    leave_pending: AtomicBool,
    sync: SyncState,
    folders: Folders,
    /// Copying items between the vault and a shared folder.
    copying: Task,
    join: Mutex<Join>,
    /// Numbers each use of a code.
    join_attempts: AtomicU64,
}

/// The app, about the vault or about one of its shared folders.
#[derive(Clone)]
pub struct AppState(Arc<Shared>, Option<Arc<OpenFolder>>);

/// The vault at `root`, keeping this device's keys for vaults of format 2 in `devices_folder`.
fn new_vault(
    root: PathBuf,
    kdf: KdfParams,
    devices_folder: &std::path::Path,
    guards: &VaultGuards,
) -> Vault {
    let mut vault: Vault = Vault::new(root, kdf).with_devices(devices_folder.to_path_buf());
    if let Some(name) = &guards.device_name {
        vault = vault.with_device_name(name.clone());
    }
    if let Some(protector) = &guards.device_protector {
        vault = vault.with_device_protector(Arc::clone(protector));
    }
    if let Some(memory) = &guards.key_memory {
        vault = vault.with_key_memory(Arc::clone(memory));
    }
    match rollback_records(guards) {
        Some(records) => vault.with_rollback_records(records),
        None => vault,
    }
}

fn rollback_records(guards: &VaultGuards) -> Option<RollbackRecords> {
    let records: RollbackRecords = RollbackRecords::new(guards.generations_folder.clone()?);
    Some(match &guards.device_protector {
        Some(protector) => records.with_protector(Arc::clone(protector)),
        None => records,
    })
}

impl AppState {
    pub fn new(settings: Settings) -> Self {
        let vault: Option<Arc<Vault>> = settings.vault_path.map(|path| {
            Arc::new(new_vault(
                path,
                settings.kdf,
                &settings.devices_folder,
                &settings.vault_guards,
            ))
        });
        let shared: Shared = Shared {
            token: settings.token,
            host: settings.host,
            config: settings.config,
            default_location: settings.default_location,
            kdf: settings.kdf,
            devices_folder: settings.devices_folder,
            vault_guards: settings.vault_guards,
            vault: RwLock::new(vault),
            platform: settings.platform,
            picker: settings.picker,
            preferences: RwLock::new(settings.preferences),
            grants: settings.grants,
            handoffs: settings.handoffs,
            explorer_menu: settings.explorer_menu,
            menu_is_off: settings.menu_is_off,
            importer: Importer::default(),
            exporter: Exporter::default(),
            checker: Task::new("check"),
            backup: Task::new("backup"),
            repair: Task::new("repair"),
            rekey: Task::new("re-key"),
            sharing: Task::new("share package"),
            protect_window: settings.protect_window,
            webview_folder: settings.webview_folder,
            updater: Arc::new(settings.updater),
            one_drive_folders: settings.one_drive_folders,
            recent_folder: settings.recent_folder,
            input_idle: settings.input_idle,
            clock: settings.clock,
            hello: settings.hello,
            clipboard: settings.clipboard,
            copied: Mutex::default(),
            network: settings.network,
            imported_sources: Mutex::default(),
            rekey_recovery_key: Mutex::default(),
            shown: RwLock::default(),
            job_start: Mutex::default(),
            last_request: Mutex::new(Instant::now()),
            last_media: Mutex::new(Instant::now()),
            reauth_until: Mutex::default(),
            leave_pending: AtomicBool::new(false),
            sync: SyncState::new(settings.fixed_relays),
            folders: Folders::default(),
            copying: Task::new("copy"),
            join: Mutex::default(),
            join_attempts: AtomicU64::default(),
        };
        Self(Arc::new(shared), None)
    }

    fn record_request(&self, at: Instant) {
        match self.0.last_request.lock() {
            Ok(mut last) => *last = at,
            Err(_) => journal::error("request clock lock poisoned"),
        }
    }

    /// Locks the vault once the window has been silent past the auto-lock delay, so a hung or
    /// crashed page cannot keep it open (see `lock_unattended`).
    fn lock_if_abandoned(&self, now: Instant) -> Result<bool, ApiError> {
        let last: Instant = *self
            .0
            .last_request
            .lock()
            .map_err(|_| internal("request clock lock poisoned"))?;
        let limit: Duration = self.preferences()?.auto_lock_minutes.delay() + ABANDON_GRACE;
        if now.saturating_duration_since(last) < limit {
            return Ok(false);
        }
        self.lock_unattended()
    }

    /// Locks the vault once Windows saw no input past the auto-lock delay, whatever the page
    /// does; media the page reports playing counts as input (see `lock_unattended`). A PC being
    /// added holds it off: the user is at that other PC.
    fn lock_if_idle(&self, now: Instant) -> Result<bool, ApiError> {
        let Some(idle): Option<Duration> = (self.0.input_idle)() else {
            return Ok(false);
        };
        let last_media: Instant = *self
            .0
            .last_media
            .lock()
            .map_err(|_| internal("media clock lock poisoned"))?;
        let limit: Duration = self.preferences()?.auto_lock_minutes.delay();
        if idle < limit || now.saturating_duration_since(last_media) < limit {
            return Ok(false);
        }
        if self.is_adding()? {
            return Ok(false);
        }
        self.lock_unattended()
    }

    /// True while a PC or a person is being let in.
    fn is_adding(&self) -> Result<bool, ApiError> {
        for state in self.each_folder()?.iter().chain([self]) {
            if state.sync_node()?.is_some_and(|node| node.is_adding()) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Locks the vault now that the user left the PC; when a job keeps it open, it locks once
    /// the job ends (see `lock_unattended`).
    fn lock_on_leave(&self) -> Result<bool, ApiError> {
        self.0.leave_pending.store(true, Ordering::SeqCst);
        self.lock_unattended()
    }

    /// Locks the vault the user left without a word. An import waiting for "Skip them?" skips
    /// them first. A running import or export is cancelled, and a later check locks once it has
    /// stopped; any other job keeps the vault open.
    fn lock_unattended(&self) -> Result<bool, ApiError> {
        self.0.importer.skip_question()?;
        let vault: Arc<Vault> = match self.vault() {
            Err(ApiError(VaultError::NotInitialized)) => return Ok(false),
            other => other?,
        };
        if !vault.is_unlocked()? {
            self.0.leave_pending.store(false, Ordering::SeqCst);
            return Ok(false);
        }
        self.0.importer.cancel()?;
        self.0.exporter.cancel()?;
        match self.lock_vault(&vault) {
            Err(VaultError::Rejected(_)) => Ok(false),
            other => Ok(other.map(|()| true)?),
        }
    }

    /// Why the vault should lock on its own now, checked in this order; `None` while it should not.
    fn unattended_reason(&self, now: Instant) -> Result<Option<&'static str>, ApiError> {
        Ok(if self.0.leave_pending.load(Ordering::SeqCst) {
            self.lock_unattended()?
                .then_some("the user left the device")
        } else if self.lock_if_abandoned(now)? {
            Some("the window stopped calling")
        } else if self.lock_if_idle(now)? {
            Some("Windows saw no input for the auto-lock delay")
        } else {
            None
        })
    }

    fn record_media(&self, at: Instant) -> Result<(), ApiError> {
        *self
            .0
            .last_media
            .lock()
            .map_err(|_| internal("media clock lock poisoned"))? = at;
        Ok(())
    }

    /// True within the grace of the user's last confirmation that it is them.
    fn reauthenticated(&self) -> Result<bool, ApiError> {
        let until: Option<Instant> = *self.reauth_until()?;
        Ok(until.is_some_and(|until| (self.0.clock)() < until))
    }

    fn record_reauth(&self) -> Result<(), ApiError> {
        *self.reauth_until()? = Some((self.0.clock)() + reauth::REAUTH_GRACE);
        Ok(())
    }

    fn reauth_until(&self) -> Result<MutexGuard<'_, Option<Instant>>, ApiError> {
        self.0
            .reauth_until
            .lock()
            .map_err(|_| internal("confirmation clock lock poisoned"))
    }

    /// What only the unlocked session may keep: the paths picked or dropped, the imported paths,
    /// an untaken recovery key, the choice of Show Only These and a confirmation of the user.
    fn forget_session(&self) -> Result<(), ApiError> {
        self.0.grants.clear()?;
        self.imported_sources()?.clear();
        self.rekey_recovery_key()?.take();
        self.reauth_until()?.take();
        self.0.leave_pending.store(false, Ordering::SeqCst);
        self.0
            .shown
            .write()
            .map_err(|_| internal("shown files lock poisoned"))?
            .clear();
        Ok(())
    }

    /// The native download of a page, such as a PDF saved from its viewer, writes a decrypted
    /// copy: only while all files may be saved and the user confirmed it is them.
    #[must_use]
    pub fn may_download(&self) -> bool {
        self.may_save() && self.reauthenticated().is_ok_and(|fresh| fresh)
    }

    /// The vault is open: its key is in memory and it may sync.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.vault()
            .is_ok_and(|vault| vault.is_unlocked().is_ok_and(|unlocked| unlocked))
    }

    /// Syncs the vault and its shared folders with every device at once: the app was away and may
    /// have missed rounds.
    pub fn catch_up(&self) {
        let caught_up: Result<(), ApiError> = self.each_folder().and_then(|folders| {
            folders
                .iter()
                .chain([self])
                .try_for_each(AppState::sync_now)
        });
        if let Err(error) = caught_up {
            journal::error(&format!("sync did not catch up: {}", error.0));
        }
    }

    /// False while only chosen files are shown, or when that cannot be told.
    #[must_use]
    pub fn may_save(&self) -> bool {
        self.shown().is_ok_and(|shown| shown.is_empty())
    }

    fn shown(&self) -> Result<Vec<NodeId>, ApiError> {
        Ok(self
            .0
            .shown
            .read()
            .map_err(|_| internal("shown files lock poisoned"))?
            .clone())
    }

    fn rekey_recovery_key(&self) -> Result<MutexGuard<'_, Option<Zeroizing<String>>>, ApiError> {
        self.0
            .rekey_recovery_key
            .lock()
            .map_err(|_| internal("re-key recovery key lock poisoned"))
    }

    /// Follows a moved executable; the app starts even if the menu entry cannot.
    pub fn refresh_explorer_menu(&self) {
        if let Err(error) = self.0.explorer_menu.refresh(&self.0.config) {
            journal::error(&format!("Explorer menu entry not updated: {error:#}"));
        }
    }
    /// Puts the protection the unlocked `vault` keeps in force.
    fn adopt_protection(&self, vault: &Vault) -> Result<(), VaultError> {
        let mut current: RwLockWriteGuard<'_, Preferences> = self
            .0
            .preferences
            .write()
            .map_err(|_| VaultError::Internal(anyhow::anyhow!("preferences lock poisoned")))?;
        let protection: Protection = Self::kept_protection(vault)?;
        *current = current.with_protection(protection);
        (self.0.protect_window)(protection.content_protection);
        Ok(())
    }

    /// What `vault` keeps, else the defaults. Nothing tells a deleted `settings.bin` from one
    /// never written, so `config.json` is never read for it: editing that file and deleting this
    /// one can at most bring the defaults back.
    fn kept_protection(vault: &Vault) -> Result<Protection, VaultError> {
        Ok(vault
            .protection()?
            .unwrap_or_else(|| Preferences::default().protection()))
    }

    /// What protects a new vault: the first one keeps what was chosen before it existed. Another
    /// one does not take over the settings of the vault it replaces.
    fn protection_of_a_new_vault(&self) -> Result<Protection, VaultError> {
        if self.vault().is_ok() {
            return Ok(Preferences::default().protection());
        }
        Ok(self.preferences().map_err(|error| error.0)?.protection())
    }

    fn preferences(&self) -> Result<Preferences, ApiError> {
        Ok(*self
            .0
            .preferences
            .read()
            .map_err(|_| internal("preferences lock poisoned"))?)
    }

    /// The vault, or the shared folder this is about.
    fn vault(&self) -> Result<Arc<Vault>, ApiError> {
        if let Some(folder) = self.scoped_vault() {
            return Ok(folder);
        }
        let current: RwLockReadGuard<'_, Option<Arc<Vault>>> = self
            .0
            .vault
            .read()
            .map_err(|_| internal("vault slot lock poisoned"))?;
        current.clone().ok_or(ApiError(VaultError::NotInitialized))
    }

    /// Locking or switching vaults mid-job would stop it halfway, or leave the key in memory.
    fn ensure_idle(&self) -> Result<(), ApiError> {
        let busy: &str = if self.0.importer.is_running()? {
            "import"
        } else if self.0.exporter.is_running()? {
            "export"
        } else if self.0.checker.is_running()? {
            "check"
        } else if self.0.backup.is_running()? {
            "backup"
        } else if self.0.repair.is_running()? {
            "repair"
        } else if self.0.rekey.is_running()? {
            "re-key"
        } else if self.0.sharing.is_running()? {
            "share package"
        } else if self.0.copying.is_running()? {
            "copy"
        } else {
            return Ok(());
        };
        Err(ApiError(VaultError::Rejected(format!(
            "Wait for the {busy} to finish first."
        ))))
    }

    fn imported_sources(&self) -> Result<MutexGuard<'_, Vec<PathBuf>>, ApiError> {
        self.0
            .imported_sources
            .lock()
            .map_err(|_| internal("imported sources lock poisoned"))
    }

    fn last_backup(&self, vault: &std::path::Path) -> Result<Option<u64>, ApiError> {
        Ok(self.0.config.last_backup(vault)?)
    }

    /// The backup itself succeeded: a reminder that cannot be saved must not report it failed.
    fn record_backup(&self, vault: &std::path::Path, folder: &std::path::Path) {
        let recorded: anyhow::Result<()> =
            self.0
                .config
                .record_backup(vault, folder, SystemTime::now());
        if let Err(error) = recorded {
            journal::error(&format!("could not record the backup time: {error:#}"));
        }
    }

    /// A re-key rewrites every file: no job may start and nothing may be deleted meanwhile.
    fn ensure_not_rekeying(&self) -> Result<(), ApiError> {
        if self.0.rekey.is_running()? {
            return Err(ApiError(VaultError::Rejected(
                "Wait for the re-key to finish first.".to_owned(),
            )));
        }
        Ok(())
    }

    fn job_start(&self) -> Result<MutexGuard<'_, ()>, ApiError> {
        self.0
            .job_start
            .lock()
            .map_err(|_| internal("job start lock poisoned"))
    }

    /// Starts a job, or deletes for good, unless a re-key runs or only chosen files are shown (a
    /// request may have passed its guard just before, and a job would keep the vault from
    /// locking); under the lock `while_idle` takes,
    /// so a re-key can never begin between this check and the start. Call it on a blocking thread
    /// when `start` takes long.
    fn start_job<T>(&self, start: impl FnOnce() -> Result<T, VaultError>) -> Result<T, VaultError> {
        let _starting: MutexGuard<'_, ()> = self.job_start()?;
        self.ensure_not_rekeying()?;
        let shown: LockResult<RwLockReadGuard<'_, Vec<NodeId>>> = self.0.shown.read();
        if !shown
            .map_err(|_| internal("shown files lock poisoned"))?
            .is_empty()
        {
            return Err(VaultError::Rejected(
                "Lock the vault first: it shows only the chosen files.".to_owned(),
            ));
        }
        start()
    }

    /// Runs `work` while no job runs and none can start: reserving a re-key, locking the vault or
    /// switching to another. The lock is taken before any other, and `work` must not start a job.
    /// It may wait for a long `start_job`, so call it on a blocking thread.
    fn while_idle<T>(&self, work: impl FnOnce() -> Result<T, VaultError>) -> Result<T, VaultError> {
        let _starting: MutexGuard<'_, ()> = self.job_start()?;
        self.ensure_idle()?;
        work()
    }

    /// Locks the vault, so its key leaves memory, with all that only an unlocked vault may keep.
    fn lock_vault(&self, vault: &Vault) -> Result<(), VaultError> {
        self.while_idle(|| {
            vault.lock()?;
            // After the lock, so a sync that was starting is stopped too (`start_sync`).
            self.stop_sync()?;
            self.close_folders()?;
            self.forget_copied_secret();
            remove_crash_reports(&self.0.webview_folder);
            Ok(self.forget_session()?)
        })
    }

    /// The vault at `root`, as this app opens every vault.
    fn vault_at(&self, root: PathBuf) -> Vault {
        new_vault(
            root,
            self.0.kdf,
            &self.0.devices_folder,
            &self.0.vault_guards,
        )
    }

    /// Remembers `vault` as the one to open from now on, then shows it. It comes in its `Arc`
    /// already: a session started before a move would leave the key away from where it was kept
    /// in RAM.
    fn switch_vault(&self, vault: Arc<Vault>) -> Result<(), VaultError> {
        let root: PathBuf = vault.root().to_path_buf();
        self.0
            .config
            .update(|config| config.vault_path = Some(root))?;
        Ok(self.replace_vault(vault)?)
    }

    /// Locks the previous vault, so its key leaves memory, before showing the new one.
    fn replace_vault(&self, vault: Arc<Vault>) -> Result<(), ApiError> {
        let mut slot: RwLockWriteGuard<'_, Option<Arc<Vault>>> = self
            .0
            .vault
            .write()
            .map_err(|_| internal("vault slot lock poisoned"))?;
        if let Some(previous) = slot.as_ref() {
            previous.lock()?;
        }
        *slot = Some(vault);
        drop(slot);
        self.stop_sync()?;
        self.close_folders()?;
        self.forget_session()
    }
}

/// A crash dump of the page can hold decrypted files, so none is kept past a run.
pub fn remove_crash_reports(webview_folder: &std::path::Path) {
    let reports: PathBuf = CRASH_REPORTS
        .iter()
        .fold(webview_folder.to_path_buf(), |path, part| path.join(part));
    match std::fs::remove_dir_all(&reports) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => journal::error(&format!("could not remove {}: {error}", reports.display())),
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0_u8, |difference, (a, b)| difference | (a ^ b))
            == 0
}

fn session_cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(SESSION_COOKIE)?.strip_prefix('='))
}

/// Runs for the life of the app on its own thread; calls `on_locked` each time it locks.
pub fn watch_unattended(state: &AppState, on_locked: &dyn Fn()) {
    loop {
        thread::sleep(ABANDON_CHECK);
        match state.unattended_reason(Instant::now()) {
            Ok(Some(reason)) => {
                journal::error(&format!("vault locked: {reason}"));
                on_locked();
            }
            Ok(None) => {}
            Err(error) => journal::error(&format!("auto-lock check failed: {}", error.0)),
        }
    }
}

/// Locks the vault because the user left the PC (`why`); true when it locked now.
#[must_use]
pub fn lock_on_leave(state: &AppState, why: &str) -> bool {
    match state.lock_on_leave() {
        Ok(locked) => {
            let outcome: &str = if locked { "locked" } else { "not locked yet" };
            journal::error(&format!("vault {outcome}: {why}"));
            locked
        }
        Err(error) => {
            journal::error(&format!("lock on {why} failed: {}", error.0));
            false
        }
    }
}

fn has_session(state: &AppState, headers: &HeaderMap) -> bool {
    session_cookie(headers)
        .is_some_and(|cookie| constant_time_eq(cookie.as_bytes(), state.0.token.as_bytes()))
}

/// Rejects other hosts (DNS rebinding), any request without the session cookie, and during Show
/// Only These all that is not one of the shown files.
async fn guard(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let mut response: Response = if let Some(rejected) = rejection(&state, &request) {
        rejected
    } else {
        if has_session(&state, request.headers()) {
            state.record_request(Instant::now());
        }
        next.run(request).await
    };
    let headers: &mut HeaderMap = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn rejection(state: &AppState, request: &Request) -> Option<Response> {
    let host: Option<&str> = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    if host != Some(state.0.host.as_str()) {
        return Some(StatusCode::FORBIDDEN.into_response());
    }
    if request.uri().path() != LAUNCH_PATH && !has_session(state, request.headers()) {
        let message: &str = "Open Fortress from its own window.";
        return Some((StatusCode::UNAUTHORIZED, message).into_response());
    }
    match state.shown() {
        Ok(shown) if shown.is_empty() || showing::allows(&shown, request) => None,
        Ok(_) => {
            let message: &str = "Lock the vault and unlock it to see everything again.";
            Some((StatusCode::FORBIDDEN, message).into_response())
        }
        Err(error) => Some(error.into_response()),
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/css/{name}", get(style))
        .route("/js/{name}", get(script))
        .route("/art/{name}", get(artwork))
        .route(
            "/favicon.svg",
            get(|| async { static_asset("image/svg+xml", FAVICON) }),
        )
        .route(LAUNCH_PATH, get(session::launch))
        .route("/api/status", get(session::status))
        .route(
            "/api/preferences",
            get(preferences::read_preferences).put(preferences::store_preferences),
        )
        .route("/api/update", get(update::read_update))
        .route("/api/update/check", post(update::check_update))
        .route("/api/update/install", post(update::install_update))
        .route("/api/pick", post(session::pick))
        .merge(session_routes())
        .merge(login_routes(&state))
        .merge(device_routes(&state))
        .route("/api/show", post(showing::show_only))
        .route("/api/marks", get(marks::list_marks).post(marks::mark_items))
        .route(
            "/api/clipboard",
            confirmed(&state, post(reauth::allow_copy)),
        )
        .nest("/api", item_routes(&state))
        .nest("/api/shared/{folder}", item_routes(&state))
        .merge(folder_routes(&state))
        .route("/api/import", get(transfer::import_progress))
        .route("/api/import/cancel", post(transfer::cancel_import))
        .route("/api/import/duplicates", post(transfer::answer_duplicates))
        .route(
            "/api/recent-shortcuts",
            get(recent::count_shortcuts).post(recent::remove_shortcuts),
        )
        .route("/api/export", get(transfer::export_progress))
        .route("/api/export/cancel", post(transfer::cancel_export))
        .route(
            "/api/check",
            get(transfer::check_progress).post(transfer::start_check),
        )
        .route(
            "/api/backup",
            get(transfer::backup_progress).post(transfer::start_backup),
        )
        .route(
            "/api/repair",
            get(transfer::repair_progress).post(transfer::start_repair),
        )
        .route(
            "/api/share",
            get(sharing::share_progress).merge(confirmed(&state, post(sharing::start_seal))),
        )
        .route("/api/share/open", post(sharing::start_open))
        .route(
            "/api/explorer-menu",
            get(explorer::read_menu).put(explorer::store_menu),
        )
        .route("/api/handoff", get(explorer::next_handoff))
        .route("/api/handoff/confirm", post(explorer::confirm_handoff))
        .route("/api/handoff/decline", post(explorer::decline_handoff))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state)
}

/// What works the same way in the vault and in a shared folder, below the path of either.
fn item_routes(state: &AppState) -> Router<AppState> {
    Router::new()
        .route("/nodes", get(nodes::list_nodes))
        .route("/folders", post(nodes::create_folder))
        .route("/nodes/{id}/rename", post(nodes::rename))
        .route("/move", post(nodes::move_nodes))
        .route("/trash", post(nodes::trash_nodes))
        .route("/restore", post(nodes::restore_nodes))
        .route("/purge", confirmed(state, post(nodes::purge_nodes)))
        .route("/import", post(transfer::start_import))
        .route("/export", confirmed(state, post(transfer::start_export)))
        .route("/files/{id}", get(files::read_file))
        .route(
            "/thumbs/{id}",
            get(files::read_thumbnail)
                .put(files::store_thumbnail)
                .layer(DefaultBodyLimit::max(MAX_THUMBNAIL_UPLOAD)),
        )
        .route("/devices/answer", post(devices::answer_pairing))
        .route("/devices/cancel", post(devices::cancel_pairing))
        .route("/sync", get(devices::sync_status).post(devices::sync_now))
}

/// Letting someone into a shared folder, changing what they may do, removing them, leaving and
/// copying files into it are for the user alone: they confirm it is them.
fn folder_routes(state: &AppState) -> Router<AppState> {
    Router::new()
        .route(
            "/api/shared",
            get(folders::list_folders).post(folders::create_folder),
        )
        .route("/api/shared/join", post(devices::start_folder_join))
        .route("/api/shared/older", post(folders::open_older))
        .route(
            "/api/shared/leave",
            confirmed(state, post(folders::leave_folder)),
        )
        .route("/api/shared/{folder}/people", get(folders::people))
        .route("/api/shared/{folder}/activity", get(folders::activity))
        .route(
            "/api/shared/{folder}/invite",
            confirmed(state, post(folders::invite)),
        )
        .route(
            "/api/shared/{folder}/role",
            confirmed(state, post(folders::change_role)),
        )
        .route("/api/shared/{folder}/name", post(folders::rename_folder))
        .route("/api/shared/{folder}/me", post(folders::rename_me))
        .route(
            "/api/copy",
            get(folders::copy_progress).merge(confirmed(state, post(folders::copy_items))),
        )
}

/// `route`, served only within the grace of the user's confirmation that it is them.
fn confirmed(state: &AppState, route: MethodRouter<AppState>) -> MethodRouter<AppState> {
    route.layer(middleware::from_fn_with_state(
        state.clone(),
        reauth::require_reauth,
    ))
}

/// Whatever hands out or destroys a secret asks the user to confirm it is them.
fn login_routes(state: &AppState) -> Router<AppState> {
    Router::new()
        .route(
            "/api/logins",
            get(logins::list_logins).post(logins::save_login),
        )
        .route("/api/logins/generate", post(logins::generate_password))
        .route("/api/logins/import", post(logins::import_logins))
        .route("/api/logins/import/wipe", post(logins::wipe_export))
        .route(
            "/api/logins/{id}/delete",
            confirmed(state, post(logins::delete_login)),
        )
        .route(
            "/api/logins/{id}/field/{field}",
            confirmed(state, get(logins::reveal_field)),
        )
        .route(
            "/api/logins/{id}/past",
            confirmed(state, get(logins::past_passwords)),
        )
        .route(
            "/api/logins/{id}/code",
            confirmed(state, get(logins::one_time_code)),
        )
        .route(
            "/api/logins/{id}/copy/{what}",
            confirmed(state, post(logins::copy_field)),
        )
}

/// Adding a device lets it read the whole vault, and removing one is final: both ask the user to
/// confirm it is them. The answer about a device follows a code that did.
fn device_routes(state: &AppState) -> Router<AppState> {
    Router::new()
        .route("/api/devices", get(devices::list_devices))
        .route(
            "/api/devices/invite",
            confirmed(state, post(devices::invite)),
        )
        .route(
            "/api/devices/remove",
            confirmed(state, post(devices::remove_device)),
        )
        .route("/api/devices/relay", post(devices::choose_relay))
        .route("/api/devices/name", post(devices::rename_device))
        .route(
            "/api/join",
            get(devices::join_status).post(devices::start_join),
        )
        .route("/api/join/nearby", get(devices::nearby))
        .route("/api/join/confirm", post(devices::confirm_join))
        .route("/api/join/cancel", post(devices::cancel_join))
}

/// Opening, unlocking and locking the vault, its password and recovery key, and the
/// confirmation that it is still the user.
fn session_routes() -> Router<AppState> {
    Router::new()
        .route("/api/setup", post(session::setup))
        .route("/api/open", post(session::open_existing))
        .route("/api/unlock", post(session::unlock))
        .route("/api/password", post(session::change_password))
        .route("/api/recovery-key", post(session::replace_recovery_key))
        .route(
            "/api/recovery-key/confirm",
            post(session::confirm_recovery_key),
        )
        .route("/api/recovery-key/test", post(session::test_recovery_key))
        .route("/api/recover", post(session::recover))
        .route(
            "/api/rekey",
            get(session::rekey_progress).post(session::start_rekey),
        )
        .route(
            "/api/rekey/recovery-key",
            post(session::take_rekey_recovery_key),
        )
        .route("/api/lock", post(session::lock))
        .route("/api/media", post(session::media_playing))
        .route(
            "/api/reauth",
            get(reauth::reauth_status).post(reauth::reauthenticate),
        )
        .route("/api/upgrade", post(session::upgrade))
}

fn find_asset(assets: &[(&str, &'static str)], name: &str) -> Option<&'static str> {
    assets
        .iter()
        .find_map(|(file, body)| (*file == name).then_some(*body))
}

fn find_script(name: &str) -> Option<&'static str> {
    find_asset(SCRIPTS, name)
}

async fn script(Path(name): Path<String>) -> Response {
    match find_script(&name) {
        Some(body) => static_asset(JAVASCRIPT, body),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn artwork(Path(name): Path<String>) -> Response {
    match ARTWORK.iter().find(|(known, _, _)| *known == name) {
        Some((_, mime, body)) => static_asset(mime, *body),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn style(Path(name): Path<String>) -> Response {
    match find_asset(STYLES, &name) {
        Some(body) => static_asset(CSS, body),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn static_asset(content_type: &'static str, body: impl IntoResponse) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CONTENT_SECURITY_POLICY, PAGE_POLICY),
        ],
        body,
    )
        .into_response()
}

/// The saved look and the version are set on `<html>` here: the CSP forbids an inline script.
fn themed_index(preferences: Preferences) -> anyhow::Result<String> {
    let tag: String = format!(
        "<html lang=\"en\" data-theme=\"{}\"{} data-version=\"{VERSION}\">",
        preferences.theme.name(),
        look_attributes(preferences.look)?
    );
    Ok(INDEX_HTML.replacen(HTML_TAG, &tag, 1))
}

/// One attribute for each choice, as `applyLook` of web/src/look.ts sets them. Every value is the
/// name of an enum's variant, so none can hold a quote.
fn look_attributes(look: Look) -> anyhow::Result<String> {
    let choices: BTreeMap<String, String> = serde_json::from_value(serde_json::to_value(look)?)?;
    Ok(choices
        .iter()
        .fold(String::new(), |attributes, (key, value)| {
            attributes + " data-look-" + key + "=\"" + value + "\""
        }))
}

async fn index(State(state): State<AppState>) -> Result<Response, ApiError> {
    let mut page: String = themed_index(state.preferences()?)?;
    if state.0.menu_is_off {
        page = page.replacen("<html ", "<html data-menu-off ", 1);
    }
    if state.0.platform == Platform::Android {
        page = page.replacen("<html ", "<html data-platform=\"android\" ", 1);
    }
    Ok(static_asset("text/html; charset=utf-8", page))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use fortress_core::testing::{ScratchDir, TestResult};

    #[test]
    fn remove_crash_reports_deletes_the_dumps_and_keeps_the_rest() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let crashpad: PathBuf = scratch.0.join("EBWebView").join("Crashpad");
        fs::create_dir_all(crashpad.join("reports"))?;
        fs::write(crashpad.join("reports").join("dump.dmp"), b"page memory")?;
        fs::write(crashpad.join("settings.dat"), b"kept")?;
        remove_crash_reports(&scratch.0);
        assert!(!crashpad.join("reports").exists());
        assert!(crashpad.join("settings.dat").exists());
        Ok(())
    }

    #[test]
    fn session_cookie_is_found_among_other_cookies() {
        let mut headers: HeaderMap = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("theme=dark; fortress_session=abc123"),
        );
        assert_eq!(session_cookie(&headers), Some("abc123"));
    }

    #[test]
    fn session_cookie_with_a_longer_name_is_ignored() {
        let mut headers: HeaderMap = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("fortress_session_old=abc123"),
        );
        assert_eq!(session_cookie(&headers), None);
    }

    /// Every relative import of every module must be a module the server serves.
    #[test]
    fn script_imports_all_resolve_to_served_scripts() {
        let missing: Vec<String> = SCRIPTS
            .iter()
            .flat_map(|(_, body)| body.split("from \"./").skip(1))
            .filter_map(|rest| rest.split('"').next())
            .filter(|name| find_script(name).is_none())
            .map(str::to_owned)
            .collect();
        assert_eq!(missing, Vec::<String>::new());
    }

    /// The cascade depends on order, so the page must link every stylesheet in `STYLES` order.
    #[test]
    fn index_links_exactly_the_styles_in_order() {
        let linked: Vec<&str> = INDEX_HTML
            .split("<link rel=\"stylesheet\" href=\"/css/")
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .collect();
        let styles: Vec<&str> = STYLES.iter().map(|(name, _)| *name).collect();
        assert_eq!(linked, styles);
    }

    /// The page policy allows no inline script or style: one in the page would not run, and
    /// allowing it would let injected markup run too.
    #[test]
    fn index_holds_no_inline_script_style_or_event_handler() {
        let inline: Vec<&str> = [
            "<script>",
            " style=",
            " onclick=",
            " onload=",
            " onerror=",
            "javascript:",
        ]
        .into_iter()
        .filter(|marker| INDEX_HTML.to_ascii_lowercase().contains(marker))
        .collect();
        assert_eq!(inline, Vec::<&str>::new());
    }

    #[test]
    fn page_policy_allows_scripts_and_styles_from_the_server_only() {
        assert!(PAGE_POLICY.contains("default-src 'none'"));
        assert!(PAGE_POLICY.contains("script-src 'self';"));
        assert!(PAGE_POLICY.contains("style-src 'self';"));
        assert!(!PAGE_POLICY.contains("unsafe"));
    }

    #[test]
    fn find_script_with_an_unknown_name_is_none() {
        assert_eq!(find_script("../vault.json"), None);
    }

    #[test]
    fn themed_index_sets_the_theme_on_the_html_tag() -> anyhow::Result<()> {
        let preferences: Preferences = Preferences {
            theme: fortress_core::config::Theme::Rose,
            ..Preferences::default()
        };
        assert!(themed_index(preferences)?.contains("<html lang=\"en\" data-theme=\"rose\" "));
        Ok(())
    }

    #[test]
    fn themed_index_sets_the_look_on_the_html_tag() -> anyhow::Result<()> {
        let preferences: Preferences = Preferences {
            look: Look {
                accent: fortress_core::config::Accent::Teal,
                ..Look::default()
            },
            ..Preferences::default()
        };
        let page: String = themed_index(preferences)?;
        assert!(page.contains(" data-look-accent=\"teal\" "));
        assert!(page.contains(" data-look-shape=\"theme\" "));
        Ok(())
    }

    #[test]
    fn themed_index_sets_the_version_on_the_html_tag() -> anyhow::Result<()> {
        let expected: String = format!("data-version=\"{}", env!("CARGO_PKG_VERSION"));
        assert!(themed_index(Preferences::default())?.contains(&expected));
        Ok(())
    }

    #[test]
    fn constant_time_eq_with_different_lengths_is_false() {
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }
}

#[cfg(test)]
mod http_tests;
