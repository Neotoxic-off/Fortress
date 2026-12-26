//! Paths the user handed to the app by dropping them on the window or picking
//! them in a native dialog. Importing deletes the originals, so only these
//! paths are accepted, never a path the page made up. A folder picked as the
//! vault location, an export destination or a backup destination is a separate
//! kind of grant and can never be imported.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Result, anyhow};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GrantKind {
    /// Dropped or picked to be moved into the vault.
    Import,
    /// Picked as the place to create or open a vault.
    Location,
    /// Picked as the folder unencrypted copies are written to.
    Export,
    /// Picked as the folder the vault is backed up to, where a mirror removes files.
    Backup,
    /// Picked as the backup damaged files are repaired from; it is only read.
    Repair,
    /// Picked as a share package to read into the vault; the package itself is never changed.
    Package,
    /// Picked as the export of another password manager, to read.
    Logins,
    /// Such an export whose logins are in the vault, so it may be erased.
    ImportedLogins,
}

#[derive(Clone, Default)]
pub struct Grants(Arc<Mutex<HashSet<(GrantKind, PathBuf)>>>);

impl Grants {
    fn granted(&self) -> Result<MutexGuard<'_, HashSet<(GrantKind, PathBuf)>>> {
        self.0
            .lock()
            .map_err(|_| anyhow!("granted paths lock poisoned"))
    }

    pub fn allow(&self, kind: GrantKind, paths: impl IntoIterator<Item = PathBuf>) -> Result<()> {
        self.granted()?
            .extend(paths.into_iter().map(|path| (kind, path)));
        Ok(())
    }

    pub fn contains(&self, kind: GrantKind, path: &Path) -> Result<bool> {
        Ok(self.granted()?.contains(&(kind, path.to_path_buf())))
    }

    pub fn clear(&self) -> Result<()> {
        self.granted()?.clear();
        Ok(())
    }

    /// Consumes every path, or none of them when one was never granted.
    pub fn take_all(&self, kind: GrantKind, paths: &[PathBuf]) -> Result<bool> {
        let mut granted: MutexGuard<'_, HashSet<(GrantKind, PathBuf)>> = self.granted()?;
        let keys: Vec<(GrantKind, PathBuf)> =
            paths.iter().map(|path| (kind, path.clone())).collect();
        if !keys.iter().all(|key| granted.contains(key)) {
            return Ok(false);
        }
        for key in &keys {
            granted.remove(key);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn clear_forgets_every_kind_of_grant() -> TestResult {
        let grants: Grants = Grants::default();
        let path: PathBuf = PathBuf::from("C:/photos");
        grants.allow(GrantKind::Import, [path.clone()])?;
        grants.allow(GrantKind::Export, [path.clone()])?;
        grants.clear()?;
        let left: [bool; 2] = [
            grants.contains(GrantKind::Import, &path)?,
            grants.contains(GrantKind::Export, &path)?,
        ];
        assert_eq!(left, [false, false]);
        Ok(())
    }

    #[test]
    fn take_all_with_granted_paths_consumes_them() -> TestResult {
        let grants: Grants = Grants::default();
        let path: PathBuf = PathBuf::from("C:/photos");
        grants.allow(GrantKind::Import, [path.clone()])?;
        assert!(grants.take_all(GrantKind::Import, std::slice::from_ref(&path))?);
        assert!(!grants.contains(GrantKind::Import, &path)?);
        Ok(())
    }

    #[test]
    fn take_all_with_one_unknown_path_consumes_nothing() -> TestResult {
        let grants: Grants = Grants::default();
        let granted: PathBuf = PathBuf::from("C:/photos");
        grants.allow(GrantKind::Import, [granted.clone()])?;
        assert!(!grants.take_all(
            GrantKind::Import,
            &[granted.clone(), PathBuf::from("C:/Windows")]
        )?);
        assert!(grants.contains(GrantKind::Import, &granted)?);
        Ok(())
    }

    #[test]
    fn take_all_of_an_import_or_location_grant_for_export_is_refused() -> TestResult {
        let grants: Grants = Grants::default();
        let folder: PathBuf = PathBuf::from("C:/Users/me/Desktop");
        grants.allow(GrantKind::Import, [folder.clone()])?;
        grants.allow(GrantKind::Location, [folder.clone()])?;
        assert!(!grants.take_all(GrantKind::Export, &[folder])?);
        Ok(())
    }

    #[test]
    fn take_all_of_an_export_grant_for_backup_is_refused() -> TestResult {
        let grants: Grants = Grants::default();
        let folder: PathBuf = PathBuf::from("E:/");
        grants.allow(GrantKind::Export, [folder.clone()])?;
        assert!(!grants.take_all(GrantKind::Backup, &[folder])?);
        Ok(())
    }

    #[test]
    fn take_all_of_a_location_grant_for_import_is_refused() -> TestResult {
        let grants: Grants = Grants::default();
        let location: PathBuf = PathBuf::from("C:/Users/me/Documents");
        grants.allow(GrantKind::Location, [location.clone()])?;
        assert!(!grants.take_all(GrantKind::Import, &[location])?);
        Ok(())
    }
}
