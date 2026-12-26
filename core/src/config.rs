//! Where the app remembers the vault location chosen in the setup wizard and
//! the window preferences (the page origin changes each launch, so the page
//! cannot keep them itself).

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Deserializer, Serialize};

use crate::journal;

pub const VAULT_FOLDER_NAME: &str = "Fortress Vault";
const APP_FOLDER_NAME: &str = "Fortress";
const CONFIG_FILE_NAME: &str = "config.json";
const WEBVIEW_FOLDER_NAME: &str = "WebView2";
const HANDOFF_FOLDER_NAME: &str = "handoff";
const DEVICES_FOLDER_NAME: &str = "devices";
const GENERATIONS_FOLDER_NAME: &str = "generations";
const WINDOW_LOCK_NAME: &str = "window.lock";
/// The delays Settings offers (web/src/idle.ts holds the same list).
const AUTO_LOCK_CHOICES: [u8; 4] = [1, 5, 15, 30];
const DEFAULT_AUTO_LOCK_MINUTES: u8 = 5;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Theme {
    #[default]
    Graphite,
    Ink,
    Slate,
    Midnight,
    Rose,
    Sage,
    Forest,
    Bordeaux,
    Terminal,
    Paper,
    Sepia,
    Porcelain,
    Contrast,
    Christmas,
    #[serde(rename = "newyear")]
    NewYear,
    Valentine,
    Blossom,
    Easter,
    Summer,
    Autumn,
    Halloween,
    Birthday,
}

impl Theme {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Graphite => "graphite",
            Self::Ink => "ink",
            Self::Slate => "slate",
            Self::Midnight => "midnight",
            Self::Rose => "rose",
            Self::Sage => "sage",
            Self::Forest => "forest",
            Self::Bordeaux => "bordeaux",
            Self::Terminal => "terminal",
            Self::Paper => "paper",
            Self::Sepia => "sepia",
            Self::Porcelain => "porcelain",
            Self::Contrast => "contrast",
            Self::Christmas => "christmas",
            Self::NewYear => "newyear",
            Self::Valentine => "valentine",
            Self::Blossom => "blossom",
            Self::Easter => "easter",
            Self::Summer => "summer",
            Self::Autumn => "autumn",
            Self::Halloween => "halloween",
            Self::Birthday => "birthday",
        }
    }

    /// The color behind the page (`--color-base` in web/css/themes.css): the window shows it until
    /// the page is drawn.
    #[must_use]
    pub const fn background(self) -> [u8; 3] {
        match self {
            Self::Graphite => [0x0a, 0x0a, 0x0b],
            Self::Ink => [0x00, 0x00, 0x00],
            Self::Slate => [0x22, 0x26, 0x2e],
            Self::Midnight => [0x0a, 0x0d, 0x16],
            Self::Rose => [0x11, 0x0b, 0x10],
            Self::Sage => [0x0b, 0x0f, 0x0d],
            Self::Forest => [0x0e, 0x15, 0x12],
            Self::Bordeaux => [0x17, 0x0b, 0x0e],
            Self::Terminal => [0x05, 0x08, 0x05],
            Self::Paper => [0xf5, 0xf5, 0xf7],
            Self::Sepia => [0xf3, 0xea, 0xdb],
            Self::Porcelain => [0xe9, 0xee, 0xf2],
            Self::Contrast => [0xff, 0xff, 0xff],
            Self::Christmas => [0x0b, 0x17, 0x12],
            Self::NewYear => [0x0a, 0x0b, 0x18],
            Self::Valentine => [0xfd, 0xee, 0xf1],
            Self::Blossom => [0xfb, 0xf3, 0xf1],
            Self::Easter => [0xf4, 0xf1, 0xfb],
            Self::Summer => [0xe8, 0xf6, 0xf8],
            Self::Autumn => [0x1a, 0x11, 0x0b],
            Self::Halloween => [0x12, 0x0c, 0x1a],
            Self::Birthday => [0xff, 0xf6, 0xe9],
        }
    }
}

/// A choice of `Look`: its values as web/src/look.ts names them, the theme's own first.
macro_rules! look_choice {
    ($(#[$doc:meta])* $name:ident { $($value:ident),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub enum $name {
            #[default]
            Theme,
            $($value),+
        }
    };
}

look_choice! {
    /// The animated background.
    Scene {
        None, Snow, Christmas, Fireworks, Hearts, Petals, Easter, Waves, Leaves, Halloween, Party,
        Stars, Aurora, Fireflies, Rain,
    }
}
look_choice! { Accent { Blue, Purple, Pink, Red, Orange, Yellow, Green, Teal } }
look_choice! { Shape { Square, Soft, Round } }
look_choice! { IconStyle { Thin, Regular, Bold, Duotone } }
look_choice! { FolderStyle { Flat, Outline, Glass } }
look_choice! { Typeface { System, Rounded, Serif, Mono } }
look_choice! { Density { Compact, Regular, Roomy } }

/// What the user changed over the theme.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Look {
    pub scene: Scene,
    pub accent: Accent,
    pub shape: Shape,
    pub icons: IconStyle,
    pub folders: FolderStyle,
    pub typeface: Typeface,
    pub density: Density,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ViewMode {
    #[default]
    Grid,
    List,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SortKey {
    #[default]
    Name,
    Modified,
    Size,
    Kind,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SortDirection {
    #[default]
    Ascending,
    Descending,
}

/// The order of the items in a folder; folders always come first.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sort {
    pub key: SortKey,
    pub direction: SortDirection,
}

/// Minutes without use before the vault locks itself: one of `AUTO_LOCK_CHOICES`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct AutoLockMinutes(u8);

impl AutoLockMinutes {
    #[must_use]
    pub fn delay(self) -> Duration {
        Duration::from_mins(u64::from(self.0))
    }
}

impl Default for AutoLockMinutes {
    fn default() -> Self {
        Self(DEFAULT_AUTO_LOCK_MINUTES)
    }
}

impl TryFrom<u8> for AutoLockMinutes {
    type Error = String;

    fn try_from(minutes: u8) -> std::result::Result<Self, Self::Error> {
        if AUTO_LOCK_CHOICES.contains(&minutes) {
            Ok(Self(minutes))
        } else {
            Err(format!("{minutes} minutes is not an auto-lock choice"))
        }
    }
}

impl From<AutoLockMinutes> for u8 {
    fn from(minutes: AutoLockMinutes) -> Self {
        minutes.0
    }
}

/// Every field but `import_explained` and `look` is required and nothing else is accepted, so a bad update is
/// refused whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Preferences {
    pub theme: Theme,
    pub view_mode: ViewMode,
    pub content_protection: bool,
    pub sort: Sort,
    pub auto_lock_minutes: AutoLockMinutes,
    /// Ask GitHub for a newer Fortress at each start.
    pub check_updates: bool,
    /// Let the backgrounds move.
    pub animated_background: bool,
    /// Optional in an update: one that leaves it out goes back to the theme as it is.
    #[serde(default)]
    pub look: Look,
    /// The user read what an import does to the originals, shown once before the first import.
    /// Optional in an update: one that leaves it out sets it back to unread.
    #[serde(default)]
    pub import_explained: ImportNotice,
}

/// Whether the one-time note on what an import does to the originals was read. Stored as a
/// boolean in JSON; an enum here keeps `Preferences` from growing a fourth plain flag.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "bool", into = "bool")]
pub enum ImportNotice {
    #[default]
    Unread,
    Read,
}

impl From<bool> for ImportNotice {
    fn from(read: bool) -> Self {
        if read { Self::Read } else { Self::Unread }
    }
}

impl From<ImportNotice> for bool {
    fn from(notice: ImportNotice) -> Self {
        notice == ImportNotice::Read
    }
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            view_mode: ViewMode::default(),
            content_protection: true,
            sort: Sort::default(),
            auto_lock_minutes: AutoLockMinutes::default(),
            check_updates: true,
            animated_background: true,
            look: Look::default(),
            import_explained: ImportNotice::Unread,
        }
    }
}

/// The preferences that protect the vault, which the vault keeps encrypted (`settings.bin`) so
/// that editing `config.json` cannot relax them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Protection {
    pub content_protection: bool,
    pub auto_lock_minutes: AutoLockMinutes,
    pub check_updates: bool,
}

impl Protection {
    /// In force until a vault's own settings are read: capture hidden, the shortest auto-lock
    /// and update checks on.
    pub const STRICTEST: Self = Self {
        content_protection: true,
        auto_lock_minutes: AutoLockMinutes(AUTO_LOCK_CHOICES[0]),
        check_updates: true,
    };
}

impl Preferences {
    #[must_use]
    pub const fn protection(&self) -> Protection {
        Protection {
            content_protection: self.content_protection,
            auto_lock_minutes: self.auto_lock_minutes,
            check_updates: self.check_updates,
        }
    }

    /// These preferences with `protection` in place of their own.
    #[must_use]
    pub const fn with_protection(self, protection: Protection) -> Self {
        Self {
            content_protection: protection.content_protection,
            auto_lock_minutes: protection.auto_lock_minutes,
            check_updates: protection.check_updates,
            ..self
        }
    }
}

/// Files written before preferences existed load with the defaults.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    #[serde(default)]
    pub vault_path: Option<PathBuf>,
    /// The executable the Explorer menu entry starts; none while the entry is off.
    #[serde(default)]
    pub explorer_menu: Option<PathBuf>,
    #[serde(default, deserialize_with = "lenient_preferences")]
    pub preferences: Preferences,
    /// When Back Up Vault last finished for each vault folder, in seconds since 1970. In plain
    /// text: it tells only a date.
    #[serde(default)]
    pub last_backups: BTreeMap<PathBuf, u64>,
    /// The folder that backup went into, so the next one takes a single click.
    #[serde(default)]
    pub backup_folders: BTreeMap<PathBuf, PathBuf>,
    /// The user's own relay for the sync of each vault folder; none for the public ones.
    #[serde(default)]
    pub sync_relays: BTreeMap<PathBuf, String>,
}

/// Saved preferences load field by field over the defaults: a field that is missing (saved
/// before it existed), unknown or no longer valid falls back alone, so the others, the vault
/// location and the app start still hold.
fn lenient_preferences<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Preferences, D::Error> {
    let saved: serde_json::Value = serde_json::Value::deserialize(deserializer)?;
    Ok(parse_saved_preferences(saved))
}

fn parse_saved_preferences(saved: serde_json::Value) -> Preferences {
    let mut kept: Preferences = Preferences::default();
    let serde_json::Value::Object(fields): serde_json::Value = saved else {
        journal::error("saved preferences ignored: not an object");
        return kept;
    };
    for (key, value) in fields {
        let Ok(serde_json::Value::Object(mut candidate)): Result<
            serde_json::Value,
            serde_json::Error,
        > = serde_json::to_value(kept) else {
            return kept;
        };
        candidate.insert(key.clone(), value);
        match Preferences::deserialize(serde_json::Value::Object(candidate)) {
            Ok(preferences) => kept = preferences,
            Err(error) => journal::error(&format!("saved preference {key} ignored: {error}")),
        }
    }
    kept
}

pub struct ConfigStore {
    path: PathBuf,
    writing: Mutex<()>,
}

impl Config {
    /// The preferences at start: with a vault, the strictest protection until it unlocks and
    /// its own settings apply; without one, the saved ones, which the first vault takes over.
    #[must_use]
    pub const fn starting_preferences(&self) -> Preferences {
        if self.vault_path.is_some() {
            self.preferences.with_protection(Protection::STRICTEST)
        } else {
            self.preferences
        }
    }
}

impl ConfigStore {
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            writing: Mutex::new(()),
        }
    }

    /// Loads, changes and saves under one lock, so concurrent updates keep each other's fields.
    pub fn update(&self, change: impl FnOnce(&mut Config)) -> Result<Config> {
        let _writing: MutexGuard<'_, ()> = self
            .writing
            .lock()
            .map_err(|_| anyhow!("config lock poisoned"))?;
        let mut config: Config = self.load()?.unwrap_or_default();
        change(&mut config);
        self.save(&config)?;
        Ok(config)
    }

    /// The user's own relay for the vault at `vault`.
    pub fn sync_relay(&self, vault: &Path) -> Result<Option<String>> {
        Ok(self
            .load()?
            .and_then(|config| config.sync_relays.get(vault).cloned()))
    }

    /// Uses `relay` for the vault at `vault` from now on, the public ones when `None`.
    pub fn choose_sync_relay(&self, vault: &Path, relay: Option<String>) -> Result<()> {
        self.update(|config| {
            match relay {
                Some(relay) => config.sync_relays.insert(vault.to_path_buf(), relay),
                None => config.sync_relays.remove(vault),
            };
        })?;
        Ok(())
    }

    /// Remembers that Back Up Vault of the vault at `vault` into `folder` finished at `at`.
    pub fn record_backup(&self, vault: &Path, folder: &Path, at: SystemTime) -> Result<()> {
        let seconds: u64 = at.duration_since(UNIX_EPOCH)?.as_secs();
        self.update(|config| {
            config.last_backups.insert(vault.to_path_buf(), seconds);
            config
                .backup_folders
                .insert(vault.to_path_buf(), folder.to_path_buf());
        })?;
        Ok(())
    }

    /// When Back Up Vault of the vault at `vault` last finished, in seconds since 1970.
    pub fn last_backup(&self, vault: &Path) -> Result<Option<u64>> {
        Ok(self
            .load()?
            .and_then(|config| config.last_backups.get(vault).copied()))
    }

    /// The folder Back Up Vault of the vault at `vault` last wrote to.
    pub fn backup_folder(&self, vault: &Path) -> Result<Option<PathBuf>> {
        Ok(self
            .load()?
            .and_then(|config| config.backup_folders.get(vault).cloned()))
    }

    pub fn load(&self) -> Result<Option<Config>> {
        match fs::read(&self.path) {
            Ok(bytes) => {
                Ok(Some(serde_json::from_slice(&bytes).with_context(|| {
                    format!("{} is not valid", self.path.display())
                })?))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => {
                Err(error).with_context(|| format!("cannot read {}", self.path.display()))
            }
        }
    }

    fn save(&self, config: &Config) -> Result<()> {
        let folder: &Path = self
            .path
            .parent()
            .ok_or_else(|| anyhow!("{} has no parent folder", self.path.display()))?;
        fs::create_dir_all(folder)?;
        let temp: PathBuf = self.path.with_extension("tmp");
        fs::write(&temp, serde_json::to_vec_pretty(config)?)?;
        fs::rename(&temp, &self.path)
            .with_context(|| format!("cannot write {}", self.path.display()))
    }
}

fn home_dir() -> Result<PathBuf> {
    env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("cannot find the home folder"))
}

/// The app's folder under the first variable set, else under `home_fallback` in the home folder.
fn app_folder(windows_variable: &str, unix_variable: &str, home_fallback: &str) -> Result<PathBuf> {
    let base: PathBuf = match env::var_os(windows_variable).or_else(|| env::var_os(unix_variable)) {
        Some(folder) => PathBuf::from(folder),
        None => home_dir()?.join(home_fallback),
    };
    Ok(base.join(APP_FOLDER_NAME))
}

pub fn config_file() -> Result<PathBuf> {
    Ok(app_folder("APPDATA", "XDG_CONFIG_HOME", ".config")?.join(CONFIG_FILE_NAME))
}

fn local_folder() -> Result<PathBuf> {
    app_folder("LOCALAPPDATA", "XDG_CACHE_HOME", ".cache")
}

/// Where this device keeps its key for each vault in format 2: never in the vault folder, which
/// backups and copies take to other machines.
pub fn devices_folder() -> Result<PathBuf> {
    Ok(local_folder()?.join(DEVICES_FOLDER_NAME))
}

/// Where this machine records the generations it last saw of each vault's files: outside the
/// vault folder, so putting back an older copy of the folder does not put back the record.
pub fn generations_folder() -> Result<PathBuf> {
    Ok(local_folder()?.join(GENERATIONS_FOLDER_NAME))
}

/// Where each process Explorer starts leaves the item it was given.
pub fn handoff_folder() -> Result<PathBuf> {
    Ok(local_folder()?.join(HANDOFF_FOLDER_NAME))
}

/// Locked by the process whose window takes items from Explorer.
pub fn window_lock_file() -> Result<PathBuf> {
    Ok(local_folder()?.join(WINDOW_LOCK_NAME))
}

/// The `WebView2` user data folder: Fortress's own, so its crash reports can be found and removed.
pub fn webview_folder() -> Result<PathBuf> {
    Ok(local_folder()?.join(WEBVIEW_FOLDER_NAME))
}

/// The folder the wizard suggests: Documents when it exists, else the home folder.
pub fn default_vault_parent() -> Result<PathBuf> {
    let home: PathBuf = home_dir()?;
    let documents: PathBuf = home.join("Documents");
    Ok(if documents.is_dir() { documents } else { home })
}

#[must_use]
pub fn vault_root(parent: &Path) -> PathBuf {
    parent.join(VAULT_FOLDER_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{ScratchDir, TestResult};

    /// Weak protection, as a `config.json` edited behind Fortress's back would hold.
    const WEAK: Protection = Protection {
        content_protection: false,
        auto_lock_minutes: AutoLockMinutes(30),
        check_updates: false,
    };

    #[test]
    fn starting_preferences_are_strictest_with_a_vault_and_saved_without_one() {
        let saved: Preferences = Preferences {
            theme: Theme::Midnight,
            ..Preferences::default()
        }
        .with_protection(WEAK);
        let with_vault: Config = Config {
            vault_path: Some(PathBuf::from("D:/Vaults/Fortress Vault")),
            preferences: saved,
            ..Config::default()
        };
        let without: Config = Config {
            vault_path: None,
            ..with_vault.clone()
        };
        assert_eq!(
            with_vault.starting_preferences(),
            saved.with_protection(Protection::STRICTEST)
        );
        assert_eq!(with_vault.starting_preferences().theme, Theme::Midnight);
        assert_eq!(without.starting_preferences(), saved);
    }

    #[test]
    fn strictest_protection_hides_capture_locks_soonest_and_checks_updates() {
        assert_eq!(
            Protection::STRICTEST,
            Protection {
                content_protection: true,
                auto_lock_minutes: AutoLockMinutes(1),
                check_updates: true,
            }
        );
        assert_eq!(
            Preferences::default().with_protection(WEAK).protection(),
            WEAK
        );
    }
    #[test]
    fn last_backup_and_its_folder_are_recorded_for_that_vault_only() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let store: ConfigStore = ConfigStore::new(scratch.0.join("config.json"));
        let at: SystemTime = UNIX_EPOCH + Duration::from_secs(1_800_000_001);
        let (one, two): (&Path, &Path) = (Path::new("D:/Vaults/One"), Path::new("D:/Vaults/Two"));
        store.record_backup(one, Path::new("E:/Backup"), at)?;
        assert_eq!(store.last_backup(one)?, Some(1_800_000_001));
        assert_eq!(store.backup_folder(one)?, Some(PathBuf::from("E:/Backup")));
        assert_eq!(store.last_backup(two)?, None);
        assert_eq!(store.backup_folder(two)?, None);
        Ok(())
    }

    #[test]
    fn record_backup_keeps_the_vault_location_and_preferences() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let store: ConfigStore = ConfigStore::new(scratch.0.join("config.json"));
        let vault: PathBuf = PathBuf::from("D:/Vaults/One");
        store.update(|config| config.vault_path = Some(vault.clone()))?;
        store.record_backup(&vault, Path::new("E:/Backup"), UNIX_EPOCH)?;
        assert_eq!(
            store.load()?.and_then(|config| config.vault_path),
            Some(vault)
        );
        Ok(())
    }

    #[test]
    fn load_without_a_file_returns_none() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        assert_eq!(
            ConfigStore::new(scratch.0.join("config.json")).load()?,
            None
        );
        Ok(())
    }

    #[test]
    fn save_then_load_returns_the_same_config() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let store: ConfigStore = ConfigStore::new(scratch.0.join("nested").join("config.json"));
        let config: Config = Config {
            vault_path: Some(PathBuf::from("D:/Vaults/Fortress Vault")),
            explorer_menu: Some(PathBuf::from("D:/Apps/fortress.exe")),
            preferences: Preferences {
                theme: Theme::Midnight,
                view_mode: ViewMode::List,
                content_protection: false,
                sort: Sort {
                    key: SortKey::Size,
                    direction: SortDirection::Descending,
                },
                auto_lock_minutes: AutoLockMinutes(15),
                check_updates: true,
                animated_background: false,
                look: Look {
                    scene: Scene::Aurora,
                    ..Look::default()
                },
                import_explained: ImportNotice::Read,
            },
            last_backups: BTreeMap::from([(
                PathBuf::from("D:/Vaults/Fortress Vault"),
                1_800_000_000,
            )]),
            backup_folders: BTreeMap::from([(
                PathBuf::from("D:/Vaults/Fortress Vault"),
                PathBuf::from("E:/Backup/Fortress Vault"),
            )]),
            sync_relays: BTreeMap::from([(
                PathBuf::from("vault"),
                "https://relay.example".to_owned(),
            )]),
        };
        store.save(&config)?;
        assert_eq!(store.load()?, Some(config));
        Ok(())
    }

    #[test]
    fn load_of_a_file_without_preferences_uses_the_defaults() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let path: PathBuf = scratch.0.join("config.json");
        fs::write(&path, br#"{ "vaultPath": "D:/Vaults/Fortress Vault" }"#)?;
        let config: Config = ConfigStore::new(path).load()?.ok_or("no config")?;
        assert_eq!(
            config.vault_path,
            Some(PathBuf::from("D:/Vaults/Fortress Vault"))
        );
        assert_eq!(config.preferences, Preferences::default());
        assert!(config.preferences.content_protection);
        assert_eq!(config.preferences.theme, Theme::Graphite);
        Ok(())
    }

    macro_rules! bad_saved_preferences_tests {
        ($($name:ident: $preferences:expr => $expected:expr,)*) => {$(
            #[test]
            fn $name() -> TestResult {
                let scratch: ScratchDir = ScratchDir::new()?;
                let path: PathBuf = scratch.0.join("config.json");
                let json: String = format!(r#"{{ "vaultPath": "D:/Vault", "preferences": {} }}"#, $preferences);
                fs::write(&path, json)?;
                let config: Config = ConfigStore::new(path).load()?.ok_or("no config")?;
                assert_eq!(config.vault_path, Some(PathBuf::from("D:/Vault")));
                assert_eq!(config.preferences, $expected);
                Ok(())
            }
        )*};
    }

    /// Rose, list, capture off, sorted by name.
    fn saved_rose() -> Preferences {
        Preferences {
            theme: Theme::Rose,
            view_mode: ViewMode::List,
            content_protection: false,
            sort: Sort::default(),
            auto_lock_minutes: AutoLockMinutes::default(),
            check_updates: true,
            animated_background: true,
            look: Look::default(),
            import_explained: ImportNotice::Unread,
        }
    }

    bad_saved_preferences_tests! {
        load_with_an_unknown_saved_theme_keeps_the_other_preferences:
            r#"{"theme":"neon","viewMode":"list","contentProtection":false}"#
            => Preferences { theme: Theme::Graphite, ..saved_rose() },
        load_with_an_unknown_saved_sort_key_keeps_the_other_preferences:
            r#"{"theme":"rose","viewMode":"list","contentProtection":false,"sort":{"key":"colour","direction":"descending"}}"#
            => saved_rose(),
        load_with_an_extra_saved_sort_field_keeps_the_other_preferences:
            r#"{"theme":"rose","viewMode":"list","contentProtection":false,"sort":{"key":"size","direction":"ascending","x":1}}"#
            => saved_rose(),
        load_with_an_extra_saved_field_keeps_the_other_preferences:
            r#"{"theme":"rose","viewMode":"list","contentProtection":false,"x":1}"#
            => saved_rose(),
        load_with_an_unoffered_saved_auto_lock_keeps_the_other_preferences:
            r#"{"theme":"rose","viewMode":"list","contentProtection":false,"autoLockMinutes":7}"#
            => saved_rose(),
        load_with_a_saved_auto_lock_keeps_it:
            r#"{"theme":"rose","viewMode":"list","contentProtection":false,"autoLockMinutes":30}"#
            => Preferences { auto_lock_minutes: AutoLockMinutes(30), ..saved_rose() },
        load_with_null_saved_preferences_keeps_the_vault_and_uses_defaults:
            "null" => Preferences::default(),
    }

    #[test]
    fn update_keeps_the_fields_it_does_not_change() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let store: ConfigStore = ConfigStore::new(scratch.0.join("config.json"));
        store.update(|config| config.vault_path = Some(PathBuf::from("D:/Vault")))?;
        store.update(|config| config.preferences.theme = Theme::Sage)?;
        let config: Config = store.load()?.ok_or("no config")?;
        assert_eq!(config.vault_path, Some(PathBuf::from("D:/Vault")));
        assert_eq!(config.preferences.theme, Theme::Sage);
        Ok(())
    }

    macro_rules! preference_tests {
        ($($name:ident: $json:expr => $valid:expr,)*) => {$(
            #[test]
            fn $name() {
                assert_eq!(serde_json::from_str::<Preferences>($json).is_ok(), $valid);
            }
        )*};
    }

    preference_tests! {
        preferences_with_every_field_are_valid:
            r#"{"theme":"rose","viewMode":"list","contentProtection":false,"sort":{"key":"modified","direction":"descending"},"autoLockMinutes":30,"checkUpdates":true,"animatedBackground":true}"# => true,
        preferences_with_a_chosen_look_are_valid:
            r#"{"theme":"newyear","viewMode":"grid","contentProtection":true,"sort":{"key":"name","direction":"ascending"},"autoLockMinutes":5,"checkUpdates":true,"animatedBackground":true,"look":{"scene":"snow","accent":"teal","shape":"round","icons":"duotone","folders":"outline","typeface":"serif","density":"compact"}}"# => true,
        preferences_with_an_unknown_look_are_invalid:
            r#"{"theme":"rose","viewMode":"grid","contentProtection":true,"sort":{"key":"name","direction":"ascending"},"autoLockMinutes":5,"checkUpdates":true,"animatedBackground":true,"look":{"scene":"\" onload=x","accent":"theme","shape":"theme","icons":"theme","folders":"theme","typeface":"theme","density":"theme"}}"# => false,
        preferences_with_an_unknown_theme_are_invalid:
            r#"{"theme":"neon","viewMode":"grid","contentProtection":true,"sort":{"key":"name","direction":"ascending"},"autoLockMinutes":5,"checkUpdates":true,"animatedBackground":true}"# => false,
        preferences_with_a_capitalized_theme_are_invalid:
            r#"{"theme":"Rose","viewMode":"grid","contentProtection":true,"sort":{"key":"name","direction":"ascending"},"autoLockMinutes":5,"checkUpdates":true,"animatedBackground":true}"# => false,
        preferences_with_an_unknown_view_mode_are_invalid:
            r#"{"theme":"sage","viewMode":"table","contentProtection":true,"sort":{"key":"name","direction":"ascending"},"autoLockMinutes":5,"checkUpdates":true,"animatedBackground":true}"# => false,
        preferences_with_a_text_flag_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":"yes","sort":{"key":"name","direction":"ascending"},"autoLockMinutes":5,"checkUpdates":true,"animatedBackground":true}"# => false,
        preferences_with_a_text_update_flag_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":{"key":"name","direction":"ascending"},"autoLockMinutes":5,"checkUpdates":"yes","animatedBackground":true}"# => false,
        preferences_with_a_text_background_flag_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":{"key":"name","direction":"ascending"},"autoLockMinutes":5,"checkUpdates":true,"animatedBackground":"no"}"# => false,
        preferences_without_a_background_flag_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":{"key":"name","direction":"ascending"},"autoLockMinutes":5,"checkUpdates":true}"# => false,
        preferences_with_a_missing_field_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true}"# => false,
        preferences_with_an_extra_field_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":{"key":"name","direction":"ascending"},"autoLockMinutes":5,"x":1}"# => false,
        preferences_with_an_unknown_sort_key_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":{"key":"colour","direction":"ascending"},"autoLockMinutes":5,"checkUpdates":true,"animatedBackground":true}"# => false,
        preferences_with_an_unknown_sort_direction_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":{"key":"size","direction":"up"},"autoLockMinutes":5,"checkUpdates":true,"animatedBackground":true}"# => false,
        preferences_with_a_sort_without_direction_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":{"key":"size"},"autoLockMinutes":5,"checkUpdates":true,"animatedBackground":true}"# => false,
        preferences_with_an_extra_sort_field_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":{"key":"size","direction":"ascending","x":1},"autoLockMinutes":5,"checkUpdates":true,"animatedBackground":true}"# => false,
        preferences_with_a_text_sort_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":"size","autoLockMinutes":5,"checkUpdates":true,"animatedBackground":true}"# => false,
        preferences_without_an_auto_lock_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":{"key":"name","direction":"ascending"}}"# => false,
        preferences_with_a_one_minute_auto_lock_are_valid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":{"key":"name","direction":"ascending"},"autoLockMinutes":1,"checkUpdates":true,"animatedBackground":true}"# => true,
        preferences_with_a_zero_minute_auto_lock_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":{"key":"name","direction":"ascending"},"autoLockMinutes":0,"checkUpdates":true,"animatedBackground":true}"# => false,
        preferences_with_an_unoffered_auto_lock_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":{"key":"name","direction":"ascending"},"autoLockMinutes":10,"checkUpdates":true,"animatedBackground":true}"# => false,
        preferences_with_a_fractional_auto_lock_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":{"key":"name","direction":"ascending"},"autoLockMinutes":5.5}"# => false,
        preferences_with_a_text_auto_lock_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":{"key":"name","direction":"ascending"},"autoLockMinutes":"5"}"# => false,
        preferences_with_a_huge_auto_lock_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":{"key":"name","direction":"ascending"},"autoLockMinutes":300,"checkUpdates":true,"animatedBackground":true}"# => false,
    }

    #[test]
    fn auto_lock_delay_is_the_minutes_as_a_duration() -> TestResult {
        assert_eq!(
            AutoLockMinutes::try_from(15)?.delay(),
            Duration::from_mins(15)
        );
        Ok(())
    }

    #[test]
    fn load_of_preferences_saved_before_sorting_keeps_them_and_sorts_by_name() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let path: PathBuf = scratch.0.join("config.json");
        let saved: &str = r#"{"theme":"rose","viewMode":"list","contentProtection":false}"#;
        fs::write(
            &path,
            format!(r#"{{ "vaultPath": "D:/Vault", "preferences": {saved} }}"#),
        )?;
        let config: Config = ConfigStore::new(path).load()?.ok_or("no config")?;
        let expected: Preferences = Preferences {
            theme: Theme::Rose,
            view_mode: ViewMode::List,
            content_protection: false,
            sort: Sort::default(),
            auto_lock_minutes: AutoLockMinutes::default(),
            check_updates: true,
            animated_background: true,
            look: Look::default(),
            import_explained: ImportNotice::Unread,
        };
        assert_eq!(config.preferences, expected);
        Ok(())
    }

    #[test]
    fn theme_name_matches_its_json_name() -> TestResult {
        for theme in [Theme::Graphite, Theme::Rose, Theme::Midnight, Theme::Sage] {
            assert_eq!(serde_json::to_value(theme)?, theme.name());
        }
        Ok(())
    }

    #[test]
    fn load_with_invalid_json_fails() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let path: PathBuf = scratch.0.join("config.json");
        fs::write(&path, b"{ not json")?;
        assert!(ConfigStore::new(path).load().is_err());
        Ok(())
    }

    /// The page and the program each hold the list of themes and their first color.
    #[test]
    fn every_theme_of_the_page_is_known_with_the_color_behind_it() -> TestResult {
        let styles: &str = include_str!("../../web/css/themes.css");
        let mut names: Vec<&str> = Vec::new();
        for block in styles.split("\n[data-theme=\"").skip(1) {
            let (name, rest): (&str, &str) = block.split_once("\"] {").ok_or("no block")?;
            let (_, color): (&str, &str) = rest.split_once("--color-base: #").ok_or("no base")?;
            let theme: Theme = serde_json::from_value(serde_json::json!(name))?;
            let [red, green, blue]: [u8; 3] = theme.background();
            assert_eq!(theme.name(), name);
            assert_eq!(
                color.get(..6),
                Some(&*format!("{red:02x}{green:02x}{blue:02x}"))
            );
            names.push(name);
        }
        assert_eq!(names.len(), 22);
        Ok(())
    }
}
