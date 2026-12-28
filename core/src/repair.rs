//! Unlock-time checks of the vault folder: interrupted writes and blobs the index lost.

use std::ffi::OsStr;
use std::fs::{self, DirEntry, File};
use std::io;
use std::path::{Path, PathBuf};

use crate::crypto::CHUNK_SIZE;
use crate::importer::{link_count, overwrite_with_zeros};
use crate::index::NodeId;

/// `rekey` is the copy a re-key writes before it replaces a file (src/vault/rekey.rs).
const TEMP_EXTENSIONS: [&str; 3] = ["part", "tmp", "rekey"];
// Mirrors the blob layout in crypto.rs: magic and nonce prefix, then one tag per chunk.
const BLOB_HEADER_BYTES: u64 = 20;
const TAG_BYTES: u64 = 16;

/// Plain size of a blob of `encrypted` bytes, derived as `crypto::decrypt_bytes` does.
#[must_use]
pub fn plain_size(encrypted: u64) -> Option<u64> {
    let body: u64 = encrypted.checked_sub(BLOB_HEADER_BYTES)?;
    let chunks: u64 = body.div_ceil(CHUNK_SIZE as u64 + TAG_BYTES).max(1);
    body.checked_sub(chunks * TAG_BYTES)
}

fn is_temp(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| TEMP_EXTENSIONS.contains(&extension))
}

/// Deletes interrupted writes, except those `keep` holds on to.
pub fn remove_temp_files(directory: &Path, keep: impl Fn(&Path) -> bool) -> io::Result<usize> {
    let mut removed: usize = 0;
    for entry in fs::read_dir(directory)? {
        let entry: DirEntry = entry?;
        let path: PathBuf = entry.path();
        if entry.file_type()?.is_file() && is_temp(&path) && !keep(&path) {
            fs::remove_file(entry.path())?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// The id of a file named `<id>`, or `<id>.<extension>` when `extension` is not empty.
fn id_named(entry: &DirEntry, extension: &str) -> Option<NodeId> {
    let name: String = entry.file_name().into_string().ok()?;
    let stem: &str = if extension.is_empty() {
        name.as_str()
    } else {
        name.strip_suffix(extension)?.strip_suffix('.')?
    };
    NodeId::try_from(stem.to_owned()).ok()
}

/// Ids of the files named after an id with `extension` (none when empty); others are left out.
pub fn ids_named(directory: &Path, extension: &str) -> io::Result<Vec<NodeId>> {
    let mut ids: Vec<NodeId> = Vec::new();
    for entry in fs::read_dir(directory)? {
        ids.extend(id_named(&entry?, extension));
    }
    Ok(ids)
}

/// Leftovers of an interrupted export. The empty file that reserved the final name goes only when
/// the partial copy was wiped here: otherwise it may be a finished empty export, or the user's.
pub fn clean_export(part: &Path, placeholder: &Path) -> io::Result<()> {
    if !remove_part(part)? {
        return Ok(());
    }
    remove_if_empty(placeholder)
}

/// Removes the file that reserved an export's name only while it is still empty: content in it
/// was written by someone else, so it stays.
pub fn remove_if_empty(placeholder: &Path) -> io::Result<()> {
    match fs::metadata(placeholder) {
        Ok(metadata) if metadata.is_file() && metadata.len() == 0 => fs::remove_file(placeholder),
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Removes an export's partial copy, as `wipe_unless_linked` does; a folder there is left alone.
/// True when it was wiped.
pub fn remove_part(part: &Path) -> io::Result<bool> {
    let metadata: fs::Metadata = match fs::symlink_metadata(part) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        other => other?,
    };
    if !metadata.is_symlink() && !metadata.is_file() {
        return Ok(false);
    }
    wipe_unless_linked(part, &metadata)
}

/// Overwrites a file with zeros, then deletes it, as `wipe_unless_linked` does.
pub fn wipe_file(path: &Path) -> io::Result<()> {
    wipe_unless_linked(path, &fs::symlink_metadata(path)?).map(drop)
}

/// Wipes and deletes the file at `path` only when it is a plain file with no other name: a
/// link, a junction or a file with other names only loses this name, so whatever it points to
/// is never touched. True when it was wiped.
fn wipe_unless_linked(path: &Path, metadata: &fs::Metadata) -> io::Result<bool> {
    if metadata.is_symlink() {
        remove_link(path, metadata)?;
        return Ok(false);
    }
    let file: File = open_without_following(path)?;
    let plain: bool = has_one_plain_name(&file)?;
    if plain {
        overwrite_with_zeros(&file, file.metadata()?.len())?;
    }
    drop(file);
    fs::remove_file(path)?;
    Ok(plain)
}

#[cfg(windows)]
fn remove_link(path: &Path, metadata: &fs::Metadata) -> io::Result<()> {
    use std::os::windows::fs::FileTypeExt;
    if metadata.file_type().is_symlink_dir() {
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    }
}

#[cfg(not(windows))]
fn remove_link(path: &Path, _metadata: &fs::Metadata) -> io::Result<()> {
    fs::remove_file(path)
}

/// Opens a link or junction itself, so a swap after the check above still never reaches its target.
#[cfg(windows)]
fn open_without_following(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    File::options()
        .read(true)
        .write(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

// shortcut: follows a link swapped in after the check. Android offers no repair; upgrade with
// O_NOFOLLOW before another system does.
#[cfg(not(windows))]
fn open_without_following(path: &Path) -> io::Result<File> {
    File::options().read(true).write(true).open(path)
}

#[cfg(windows)]
fn has_one_plain_name(file: &File) -> io::Result<bool> {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let metadata: fs::Metadata = file.metadata()?;
    let reparse: bool = metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    Ok(metadata.is_file() && !reparse && link_count(file)? == 1)
}

#[cfg(not(windows))]
fn has_one_plain_name(file: &File) -> io::Result<bool> {
    Ok(file.metadata()?.is_file() && link_count(file)? == 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{MasterKey, encrypt_bytes};
    use crate::testing::{ScratchDir, TestResult};

    #[test]
    fn plain_size_inverts_the_encrypted_size_at_every_chunk_boundary() -> TestResult {
        let key: MasterKey = MasterKey::generate()?;
        let sizes: [usize; 6] = [
            0,
            1,
            CHUNK_SIZE - 1,
            CHUNK_SIZE,
            CHUNK_SIZE + 1,
            2 * CHUNK_SIZE,
        ];
        let derived: Vec<Option<u64>> = sizes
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
        let scratch: ScratchDir = ScratchDir::new()?;
        let path: PathBuf = scratch.0.join("secret");
        fs::write(&path, b"secret bytes")?;
        wipe_file(&path)?;
        assert!(!path.exists());
        Ok(())
    }

    #[test]
    fn clean_export_of_a_hard_link_keeps_the_other_name_and_the_placeholder() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let victim: PathBuf = scratch.0.join("thesis.docx");
        fs::write(&victim, b"years of work")?;
        let part: PathBuf = scratch.0.join(".part");
        fs::hard_link(&victim, &part)?;
        let placeholder: PathBuf = scratch.0.join("notes.txt");
        fs::write(&placeholder, b"")?;
        clean_export(&part, &placeholder)?;
        assert_eq!(fs::read(&victim)?, b"years of work");
        assert!(!part.exists());
        assert!(placeholder.exists());
        Ok(())
    }

    /// A `Documents` folder holding a file, and a junction to it at `link` (no privilege needed).
    #[cfg(windows)]
    fn junction_to_documents(scratch: &ScratchDir, link: &Path) -> TestResult {
        let target: PathBuf = scratch.0.join("Documents");
        fs::create_dir(&target)?;
        fs::write(target.join("thesis.docx"), b"years of work")?;
        let made: std::process::Output = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(&target)
            .output()?;
        assert!(made.status.success());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn clean_export_of_a_junction_removes_only_the_junction() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let part: PathBuf = scratch.0.join(".part");
        junction_to_documents(&scratch, &part)?;
        clean_export(&part, &scratch.0.join("notes.txt"))?;
        assert!(fs::symlink_metadata(&part).is_err());
        assert_eq!(
            fs::read(scratch.0.join("Documents").join("thesis.docx"))?,
            b"years of work"
        );
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn wipe_file_of_a_junction_removes_only_the_junction() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let meta: PathBuf = scratch.0.join("0123456789abcdef0123456789abcdef.meta");
        junction_to_documents(&scratch, &meta)?;
        wipe_file(&meta)?;
        assert!(fs::symlink_metadata(&meta).is_err());
        assert_eq!(
            fs::read(scratch.0.join("Documents").join("thesis.docx"))?,
            b"years of work"
        );
        Ok(())
    }

    #[test]
    fn wipe_file_of_a_hard_link_removes_only_its_name_and_keeps_the_bytes() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let victim: PathBuf = scratch.0.join("thesis.docx");
        fs::write(&victim, b"years of work")?;
        let meta: PathBuf = scratch.0.join("0123456789abcdef0123456789abcdef.meta");
        fs::hard_link(&victim, &meta)?;
        wipe_file(&meta)?;
        assert!(!meta.exists());
        assert_eq!(fs::read(&victim)?, b"years of work");
        Ok(())
    }

    #[test]
    fn wipe_file_of_a_missing_file_fails() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        assert!(wipe_file(&scratch.0.join("missing")).is_err());
        Ok(())
    }

    #[test]
    fn remove_temp_files_removes_only_part_tmp_and_rekey_files() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let names: [&str; 5] = ["a.part", "b.tmp", "c.rekey", "keep", "keep.bin"];
        for name in names {
            fs::write(scratch.0.join(name), b"x")?;
        }
        let removed: usize = remove_temp_files(&scratch.0, |_| false)?;
        let mut left: Vec<String> = fs::read_dir(&scratch.0)?
            .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
            .collect::<io::Result<_>>()?;
        left.sort();
        assert_eq!(
            (removed, left),
            (3, vec!["keep".to_owned(), "keep.bin".to_owned()])
        );
        Ok(())
    }

    #[test]
    fn ids_named_finds_only_files_named_after_an_id_with_the_extension() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let id: NodeId = NodeId::generate()?;
        for name in [
            id.as_str().to_owned(),
            format!("{}.meta", id.as_str()),
            format!("{}.part", id.as_str()),
            "notes.meta".to_owned(),
        ] {
            fs::write(scratch.0.join(name), b"x")?;
        }
        assert_eq!(
            (ids_named(&scratch.0, "")?, ids_named(&scratch.0, "meta")?),
            (vec![id.clone()], vec![id])
        );
        Ok(())
    }
}
