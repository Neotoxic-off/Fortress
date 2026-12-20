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

/// Every field is required and nothing else is accepted, so a bad update is refused whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Preferences {
    pub theme: Theme,
    pub view_mode: ViewMode,
    pub content_protection: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            view_mode: ViewMode::default(),
            content_protection: true,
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

/// Saved preferences that no longer parse fall back to the defaults, so the vault location
/// still loads and the app still starts.
fn lenient_preferences<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Preferences, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(Preferences::deserialize(value).unwrap_or_else(|error| {
        journal::error(&format!("saved preferences ignored: {error}"));
        Preferences::default()
    }))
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
        ($($name:ident: $preferences:expr,)*) => {$(
            #[test]
            fn $name() -> TestResult {
                let scratch = ScratchDir::new()?;
                let path = scratch.0.join("config.json");
                let json = format!(r#"{{ "vaultPath": "D:/Vault", "preferences": {} }}"#, $preferences);
                fs::write(&path, json)?;
                let config = ConfigStore::new(path).load()?.ok_or("no config")?;
                assert_eq!(config.vault_path, Some(PathBuf::from("D:/Vault")));
                assert_eq!(config.preferences, Preferences::default());
                Ok(())
            }
        )*};
    }

    bad_saved_preferences_tests! {
        load_with_an_unknown_saved_theme_keeps_the_vault_and_uses_defaults:
            r#"{"theme":"neon","viewMode":"grid","contentProtection":false}"#,
        load_with_a_partial_saved_preferences_keeps_the_vault_and_uses_defaults:
            r#"{"theme":"rose"}"#,
        load_with_an_extra_saved_field_keeps_the_vault_and_uses_defaults:
            r#"{"theme":"rose","viewMode":"list","contentProtection":false,"x":1}"#,
        load_with_null_saved_preferences_keeps_the_vault_and_uses_defaults: "null",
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
            r#"{"theme":"rose","viewMode":"list","contentProtection":false}"# => true,
        preferences_with_an_unknown_theme_are_invalid:
            r#"{"theme":"neon","viewMode":"grid","contentProtection":true}"# => false,
        preferences_with_a_capitalized_theme_are_invalid:
            r#"{"theme":"Rose","viewMode":"grid","contentProtection":true}"# => false,
        preferences_with_an_unknown_view_mode_are_invalid:
            r#"{"theme":"sage","viewMode":"table","contentProtection":true}"# => false,
        preferences_with_a_text_flag_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":"yes"}"# => false,
        preferences_with_a_missing_field_are_invalid:
            r#"{"theme":"sage","viewMode":"grid"}"# => false,
        preferences_with_an_extra_field_are_invalid:
            r#"{"theme":"sage","viewMode":"grid","contentProtection":true,"x":1}"# => false,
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
