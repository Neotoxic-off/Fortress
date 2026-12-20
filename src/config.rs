//! Where the app remembers the vault location chosen in the setup wizard and
//! the window preferences (the page origin changes each launch, so the page
//! cannot keep them itself).

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Deserializer, Serialize};

use crate::journal;

pub const VAULT_FOLDER_NAME: &str = "Fortress Vault";
const APP_FOLDER_NAME: &str = "Fortress";
const CONFIG_FILE_NAME: &str = "config.json";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Theme {
    #[default]
    Graphite,
    Rose,
    Midnight,
    Sage,
}

impl Theme {
    pub fn name(self) -> &'static str {
        match self {
            Self::Graphite => "graphite",
            Self::Rose => "rose",
            Self::Midnight => "midnight",
            Self::Sage => "sage",
        }
    }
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

/// Every field is required and nothing else is accepted, so a bad update is refused whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Preferences {
    pub theme: Theme,
    pub view_mode: ViewMode,
    pub content_protection: bool,
    pub sort: Sort,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            view_mode: ViewMode::default(),
            content_protection: true,
            sort: Sort::default(),
        }
    }
}

/// Files written before preferences existed load with the defaults.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    #[serde(default)]
    pub vault_path: Option<PathBuf>,
    #[serde(default, deserialize_with = "lenient_preferences")]
    pub preferences: Preferences,
}

/// Saved preferences load field by field over the defaults: a field that is missing (saved
/// before it existed), unknown or no longer valid falls back alone, so the others, the vault
/// location and the app start still hold.
fn lenient_preferences<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Preferences, D::Error> {
    let saved = serde_json::Value::deserialize(deserializer)?;
    Ok(parse_saved_preferences(saved))
}

fn parse_saved_preferences(saved: serde_json::Value) -> Preferences {
    let mut kept = Preferences::default();
    let serde_json::Value::Object(fields) = saved else {
        journal::error("saved preferences ignored: not an object");
        return kept;
    };
    for (key, value) in fields {
        let Ok(serde_json::Value::Object(mut candidate)) = serde_json::to_value(kept) else {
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

impl ConfigStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            writing: Mutex::new(()),
        }
    }

    /// Loads, changes and saves under one lock, so concurrent updates keep each other's fields.
    pub fn update(&self, change: impl FnOnce(&mut Config)) -> Result<Config> {
        let _writing = self
            .writing
            .lock()
            .map_err(|_| anyhow!("config lock poisoned"))?;
        let mut config = self.load()?.unwrap_or_default();
        change(&mut config);
        self.save(&config)?;
        Ok(config)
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
        let folder = self
            .path
            .parent()
            .ok_or_else(|| anyhow!("{} has no parent folder", self.path.display()))?;
        fs::create_dir_all(folder)?;
        let temp = self.path.with_extension("tmp");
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

pub fn config_file() -> Result<PathBuf> {
    let base = match env::var_os("APPDATA").or_else(|| env::var_os("XDG_CONFIG_HOME")) {
        Some(folder) => PathBuf::from(folder),
        None => home_dir()?.join(".config"),
    };
    Ok(base.join(APP_FOLDER_NAME).join(CONFIG_FILE_NAME))
}

/// The folder the wizard suggests: Documents when it exists, else the home folder.
pub fn default_vault_parent() -> Result<PathBuf> {
    let home = home_dir()?;
    let documents = home.join("Documents");
    Ok(if documents.is_dir() { documents } else { home })
}

pub fn vault_root(parent: &Path) -> PathBuf {
    parent.join(VAULT_FOLDER_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::tests::{ScratchDir, TestResult};

    #[test]
    fn load_without_a_file_returns_none() -> TestResult {
        let scratch = ScratchDir::new()?;
        assert_eq!(
            ConfigStore::new(scratch.0.join("config.json")).load()?,
            None
        );
        Ok(())
    }

    #[test]
    fn save_then_load_returns_the_same_config() -> TestResult {
        let scratch = ScratchDir::new()?;
        let store = ConfigStore::new(scratch.0.join("nested").join("config.json"));
        let config = Config {
            vault_path: Some(PathBuf::from("D:/Vaults/Fortress Vault")),
            preferences: Preferences {
                theme: Theme::Midnight,
                view_mode: ViewMode::List,
                content_protection: false,
                sort: Sort {
                    key: SortKey::Size,
                    direction: SortDirection::Descending,
                },
            },
        };
        store.save(&config)?;
        assert_eq!(store.load()?, Some(config));
        Ok(())
    }

    #[test]
    fn load_of_a_file_without_preferences_uses_the_defaults() -> TestResult {
        let scratch = ScratchDir::new()?;
        let path = scratch.0.join("config.json");
        fs::write(&path, br#"{ "vaultPath": "D:/Vaults/Fortress Vault" }"#)?;
        let config = ConfigStore::new(path).load()?.ok_or("no config")?;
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
                let scratch = ScratchDir::new()?;
                let path = scratch.0.join("config.json");
                let json = format!(r#"{{ "vaultPath": "D:/Vault", "preferences": {} }}"#, $preferences);
                fs::write(&path, json)?;
                let config = ConfigStore::new(path).load()?.ok_or("no config")?;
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
        load_with_null_saved_preferences_keeps_the_vault_and_uses_defaults:
            "null" => Preferences::default(),
    }

    #[test]
    fn update_keeps_the_fields_it_does_not_change() -> TestResult {
        let scratch = ScratchDir::new()?;
        let store = ConfigStore::new(scratch.0.join("config.json"));
        store.update(|config| config.vault_path = Some(PathBuf::from("D:/Vault")))?;
        store.update(|config| config.preferences.theme = Theme::Sage)?;
        let config = store.load()?.ok_or("no config")?;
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
            r#"{"theme":"rose","viewMode":"list","contentProtection":false,"sort":{"key":"modified","direction":"descending"}}"# => true,
        preferences_with_an_unknown_theme_are_invalid:
            r#"{"theme":"neon","viewMode":"grid","contentProtection":true,"sort":{"key":"name","direction":"ascending"}}"# => false,
        preferences_with_a_capitalized_theme_are_invalid:
            r#"{"theme":"Rose","viewMode":"grid","contentProtection":true,"sort":{"key":"name","direction":"ascending"}}"# => false,
        preferences_with_an_unknown_view_mode_are_invalid:
            r#"{"theme":"sage","viewMode":"table","contentProtection":true,"sort":{"key":"name","direction":"ascending"}}"# => false,
        preferences_with_a_text_flag_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":"yes","sort":{"key":"name","direction":"ascending"}}"# => false,
        preferences_with_a_missing_field_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true}"# => false,
        preferences_with_an_extra_field_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":{"key":"name","direction":"ascending"},"x":1}"# => false,
        preferences_with_an_unknown_sort_key_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":{"key":"colour","direction":"ascending"}}"# => false,
        preferences_with_an_unknown_sort_direction_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":{"key":"size","direction":"up"}}"# => false,
        preferences_with_a_sort_without_direction_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":{"key":"size"}}"# => false,
        preferences_with_an_extra_sort_field_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":{"key":"size","direction":"ascending","x":1}}"# => false,
        preferences_with_a_text_sort_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"sort":"size"}"# => false,
    }

    #[test]
    fn load_of_preferences_saved_before_sorting_keeps_them_and_sorts_by_name() -> TestResult {
        let scratch = ScratchDir::new()?;
        let path = scratch.0.join("config.json");
        let saved = r#"{"theme":"rose","viewMode":"list","contentProtection":false}"#;
        fs::write(
            &path,
            format!(r#"{{ "vaultPath": "D:/Vault", "preferences": {saved} }}"#),
        )?;
        let config = ConfigStore::new(path).load()?.ok_or("no config")?;
        let expected = Preferences {
            theme: Theme::Rose,
            view_mode: ViewMode::List,
            content_protection: false,
            sort: Sort::default(),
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
        let scratch = ScratchDir::new()?;
        let path = scratch.0.join("config.json");
        fs::write(&path, b"{ not json")?;
        assert!(ConfigStore::new(path).load().is_err());
        Ok(())
    }
}
