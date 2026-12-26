//! Helpers the tests of this crate and of the apps built on it share: a scratch folder, a vault
//! with a fast key derivation, and a file imported into it.

use std::fs;
#[cfg(windows)]
use std::fs::File;
#[cfg(windows)]
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use crate::crypto::{KdfParams, random_bytes, to_hex};
use crate::index::Node;
use crate::oplog::SecretProtector;
use crate::path_text::plain_path;
use crate::vault::{KeyMemory, NewFile, StagedFile, Vault, VaultError};
use zeroize::Zeroizing;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

pub const FAST_KDF: KdfParams = KdfParams {
    memory_kib: 64,
    iterations: 1,
    parallelism: 1,
};
pub const PASSWORD: &str = "correct horse battery staple";

/// A scratch directory removed when the test ends.
pub struct ScratchDir(pub PathBuf);

impl ScratchDir {
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        // The temp folder may be spelled with a short name or a link, as on GitHub's runners.
        let temp: String =
            plain_path(&std::env::temp_dir().canonicalize()?).ok_or("not Unicode")?;
        let path: PathBuf =
            Path::new(&temp).join(format!("fortress-test-{}", to_hex(&random_bytes::<8>()?)));
        fs::create_dir_all(&path)?;
        Ok(Self(path))
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("could not remove {}: {error}", self.0.display());
        }
    }
}

pub fn new_vault(scratch: &ScratchDir) -> Result<Vault, Box<dyn std::error::Error>> {
    let vault: Vault = Vault::new(scratch.0.join("vault"), FAST_KDF);
    vault.create(PASSWORD)?;
    Ok(vault)
}

pub fn import(
    vault: &Vault,
    scratch: &ScratchDir,
    name: &str,
    content: &[u8],
) -> Result<Node, Box<dyn std::error::Error>> {
    let source: PathBuf = scratch.0.join(name);
    fs::write(&source, content)?;
    let staged: StagedFile = vault.stage_file(&source, &mut |_| Ok(()))?;
    let mut results: Vec<Result<Node, VaultError>> = vault.commit_files(vec![NewFile {
        replaces: None,
        parent: None,
        name: name.to_owned(),
        staged,
        modified: None,
    }])?;
    Ok(results.pop().ok_or("nothing committed")??)
}

/// Others may read a file held with this, but nothing may replace or remove it.
#[cfg(windows)]
pub const SHARE_READ: u32 = 0x1;
/// Nothing may even read a file held with this.
#[cfg(windows)]
pub const SHARE_NOTHING: u32 = 0x0;

/// Holds `path` open the way another program can, until the handle closes.
#[cfg(windows)]
pub fn hold_open(path: &Path, share_mode: u32) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    File::options().read(true).share_mode(share_mode).open(path)
}

/// Makes a folder link at `link` to `target`, as anyone can without administrator rights.
#[cfg(windows)]
pub fn junction(link: &Path, target: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let made: std::process::Output = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([link, target])
        .output()?;
    if made.status.success() {
        Ok(())
    } else {
        Err("mklink could not make a junction".into())
    }
}

const SEALED_MARK: &[u8] = b"sealed:";

/// Seals by flipping every bit behind a marker, and refuses what it did not seal: how DPAPI
/// behaves, without the OS.
pub struct FlipProtector;

impl SecretProtector for FlipProtector {
    fn protect(&self, secret: &[u8]) -> std::io::Result<Vec<u8>> {
        let flipped: Vec<u8> = secret.iter().map(|byte| !byte).collect();
        Ok([SEALED_MARK, &flipped].concat())
    }

    fn unprotect(&self, sealed: &[u8]) -> std::io::Result<Zeroizing<Vec<u8>>> {
        let flipped: &[u8] = sealed
            .strip_prefix(SEALED_MARK)
            .ok_or_else(|| std::io::Error::other("not sealed for this account"))?;
        Ok(Zeroizing::new(flipped.iter().map(|byte| !byte).collect()))
    }
}

/// Records what a vault asks of the memory of its key.
#[derive(Default)]
pub struct RecordedMemory(Mutex<Vec<(&'static str, Range<usize>)>>);

impl RecordedMemory {
    /// Each call so far, `keep` or `release`, with its region.
    pub fn calls(&self) -> Result<Vec<(&'static str, Range<usize>)>, String> {
        Ok(self
            .0
            .lock()
            .map_err(|_| "key memory record poisoned")?
            .clone())
    }
}

impl KeyMemory for RecordedMemory {
    fn keep(&self, region: &Range<usize>) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(("keep", region.clone()));
    }

    fn release(&self, region: &Range<usize>) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(("release", region.clone()));
    }
}

/// Enough of a JPEG for a vault to keep as a thumbnail: its start marker.
pub const THUMBNAIL: &[u8] = b"\xFF\xD8thumbnail";
