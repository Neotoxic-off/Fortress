//! Where the app remembers the vault location chosen in the setup wizard.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};

pub const VAULT_FOLDER_NAME: &str = "Fortress Vault";
const APP_FOLDER_NAME: &str = "Fortress";
const CONFIG_FILE_NAME: &str = "config.json";

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub vault_path: PathBuf,
}

pub struct ConfigStore {
    path: PathBuf,
}

impl ConfigStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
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

    pub fn save(&self, config: &Config) -> Result<()> {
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
            vault_path: PathBuf::from("D:/Vaults/Fortress Vault"),
        };
        store.save(&config)?;
        assert_eq!(store.load()?, Some(config));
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
