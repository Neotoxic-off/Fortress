//! Unlock-time checks of the vault folder: interrupted writes and blobs the index lost.

use std::ffi::OsStr;
use std::fs::{self, DirEntry, File};
use std::io;
use std::path::Path;

use crate::crypto::CHUNK_SIZE;
use crate::importer::overwrite_with_zeros;
use crate::index::NodeId;

const TEMP_EXTENSIONS: [&str; 2] = ["part", "tmp"];
// Mirrors the blob layout in crypto.rs: magic and nonce prefix, then one tag per chunk.
const BLOB_HEADER_BYTES: u64 = 20;
const TAG_BYTES: u64 = 16;

/// Plain size of a blob of `encrypted` bytes, derived as `crypto::decrypt_bytes` does.
pub fn plain_size(encrypted: u64) -> Option<u64> {
    let body = encrypted.checked_sub(BLOB_HEADER_BYTES)?;
    let chunks = body.div_ceil(CHUNK_SIZE as u64 + TAG_BYTES).max(1);
    body.checked_sub(chunks * TAG_BYTES)
}

fn is_temp(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| TEMP_EXTENSIONS.contains(&extension))
}

/// Deletes interrupted writes; ids have no extension, so no index entry names one.
pub fn remove_temp_files(directory: &Path) -> io::Result<usize> {
    let mut removed = 0;
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_type()?.is_file() && is_temp(&entry.path()) {
            fs::remove_file(entry.path())?;
            removed += 1;
        }
    }
    Ok(removed)
}

fn blob_id(entry: &DirEntry) -> Option<NodeId> {
    NodeId::try_from(entry.file_name().into_string().ok()?).ok()
}

/// Blobs whose id is not listed; other files are left alone.
pub fn unlisted_blobs(
    directory: &Path,
    is_listed: impl Fn(&NodeId) -> bool,
) -> io::Result<Vec<NodeId>> {
    let mut unlisted = Vec::new();
    for entry in fs::read_dir(directory)? {
        if let Some(id) = blob_id(&entry?).filter(|id| !is_listed(id)) {
            unlisted.push(id);
        }
    }
    Ok(unlisted)
}

/// Overwrites a file with zeros, then deletes it.
pub fn wipe_file(path: &Path) -> io::Result<()> {
    let file = File::options().write(true).open(path)?;
    overwrite_with_zeros(&file, file.metadata()?.len())?;
    drop(file);
    fs::remove_file(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{MasterKey, encrypt_bytes};
    use crate::vault::tests::{ScratchDir, TestResult};

    #[test]
    fn plain_size_inverts_the_encrypted_size_at_every_chunk_boundary() -> TestResult {
        let key = MasterKey::generate()?;
        let sizes = [
            0,
            1,
            CHUNK_SIZE - 1,
            CHUNK_SIZE,
            CHUNK_SIZE + 1,
            2 * CHUNK_SIZE,
        ];
        let derived = sizes
            .iter()
            .map(|size| {
                Ok(plain_size(
                    encrypt_bytes(&key, &vec![0; *size])?.len() as u64
                ))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        let expected: Vec<Option<u64>> = sizes.iter().map(|size| Some(*size as u64)).collect();
        assert_eq!(derived, expected);
        Ok(())
    }

    #[test]
    fn plain_size_of_a_blob_shorter_than_its_header_is_none() {
        assert_eq!(plain_size(BLOB_HEADER_BYTES - 1), None);
    }

    #[test]
    fn wipe_file_deletes_the_file() -> TestResult {
        let scratch = ScratchDir::new()?;
        let path = scratch.0.join("secret");
        fs::write(&path, b"secret bytes")?;
        wipe_file(&path)?;
        assert!(!path.exists());
        Ok(())
    }

    #[test]
    fn wipe_file_of_a_missing_file_fails() -> TestResult {
        let scratch = ScratchDir::new()?;
        assert!(wipe_file(&scratch.0.join("missing")).is_err());
        Ok(())
    }

    #[test]
    fn remove_temp_files_removes_only_part_and_tmp_files() -> TestResult {
        let scratch = ScratchDir::new()?;
        let names = ["a.part", "b.tmp", "keep", "keep.bin"];
        for name in names {
            fs::write(scratch.0.join(name), b"x")?;
        }
        let removed = remove_temp_files(&scratch.0)?;
        let mut left: Vec<String> = fs::read_dir(&scratch.0)?
            .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
            .collect::<io::Result<_>>()?;
        left.sort();
        assert_eq!(
            (removed, left),
            (2, vec!["keep".to_owned(), "keep.bin".to_owned()])
        );
        Ok(())
    }
}
