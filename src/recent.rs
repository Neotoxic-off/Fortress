//! Windows Recent: Explorer keeps a shortcut (`.lnk`) there for each file and folder opened.
//! Once an import erased the originals, those shortcuts still name them; this finds and removes
//! them. Only those shortcut files are read: jump lists and the thumbnail cache are not.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use fortress_core::journal;

/// Shell Link header (MS-SHLLINK 2.1): its size and class id.
const LINK_HEADER_SIZE: usize = 0x4C;
const LINK_CLSID: [u8; 16] = [
    0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const LINK_FLAGS_OFFSET: usize = 20;
const HAS_LINK_TARGET_ID_LIST: usize = 0x1;
const HAS_LINK_INFO: usize = 0x2;
/// `LinkInfo` (MS-SHLLINK 2.3): field offsets, the flag for a local path and the header size
/// from which the Unicode path offsets are present.
const INFO_HEADER_SIZE_OFFSET: usize = 4;
const INFO_FLAGS_OFFSET: usize = 8;
const LOCAL_BASE_PATH_OFFSET: usize = 16;
const COMMON_PATH_SUFFIX_OFFSET: usize = 24;
const LOCAL_BASE_PATH_UNICODE_OFFSET: usize = 28;
const COMMON_PATH_SUFFIX_UNICODE_OFFSET: usize = 32;
const VOLUME_ID_AND_LOCAL_BASE_PATH: usize = 0x1;
const UNICODE_INFO_HEADER_SIZE: usize = 0x24;
/// Explorer's shortcuts are a few KB; a larger file is not one of them.
const MAX_LINK_BYTES: u64 = 64 * 1024;
const LINK_EXTENSION: &str = "lnk";

/// `%APPDATA%\Microsoft\Windows\Recent`, when `APPDATA` is set.
#[must_use]
pub fn recent_folder() -> Option<PathBuf> {
    let app_data: OsString = env::var_os("APPDATA")?;
    Some(
        PathBuf::from(app_data)
            .join("Microsoft")
            .join("Windows")
            .join("Recent"),
    )
}

fn u16_at(bytes: &[u8], offset: usize) -> Option<usize> {
    let field: &[u8] = bytes.get(offset..offset.checked_add(2)?)?;
    Some(usize::from(u16::from_le_bytes(field.try_into().ok()?)))
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<usize> {
    let field: &[u8] = bytes.get(offset..offset.checked_add(4)?)?;
    usize::try_from(u32::from_le_bytes(field.try_into().ok()?)).ok()
}

// shortcut: a non-ASCII path in the system code page is skipped, never guessed; decode it with
// the code page if users report shortcuts left behind.
fn ansi_at(info: &[u8], offset: usize) -> Option<String> {
    let text: &[u8] = info.get(offset..)?.split(|byte| *byte == 0).next()?;
    text.is_ascii()
        .then(|| String::from_utf8(text.to_vec()).ok())
        .flatten()
}

fn utf16_at(info: &[u8], offset: usize) -> Option<String> {
    let units: Vec<u16> = info
        .get(offset..)?
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .take_while(|unit| *unit != 0)
        .collect();
    String::from_utf16(&units).ok()
}

/// `LocalBasePath` followed by `CommonPathSuffix`, in Unicode when the `LinkInfo` holds both.
fn local_path(info: &[u8]) -> Option<String> {
    if u32_at(info, INFO_FLAGS_OFFSET)? & VOLUME_ID_AND_LOCAL_BASE_PATH == 0 {
        return None;
    }
    let path: String = if u32_at(info, INFO_HEADER_SIZE_OFFSET)? >= UNICODE_INFO_HEADER_SIZE {
        utf16_at(info, u32_at(info, LOCAL_BASE_PATH_UNICODE_OFFSET)?)?
            + &utf16_at(info, u32_at(info, COMMON_PATH_SUFFIX_UNICODE_OFFSET)?)?
    } else {
        ansi_at(info, u32_at(info, LOCAL_BASE_PATH_OFFSET)?)?
            + &ansi_at(info, u32_at(info, COMMON_PATH_SUFFIX_OFFSET)?)?
    };
    Some(path)
}

/// The local path a shortcut points to; `None` when it names none or is malformed.
#[must_use]
pub fn link_target(bytes: &[u8]) -> Option<String> {
    let is_link: bool = u32_at(bytes, 0)? == LINK_HEADER_SIZE && bytes.get(4..20)? == LINK_CLSID;
    let flags: usize = u32_at(bytes, LINK_FLAGS_OFFSET)?;
    if !is_link || flags & HAS_LINK_INFO == 0 {
        return None;
    }
    let mut offset: usize = LINK_HEADER_SIZE;
    if flags & HAS_LINK_TARGET_ID_LIST != 0 {
        offset = offset.checked_add(2 + u16_at(bytes, offset)?)?;
    }
    let info: &[u8] = bytes.get(offset..)?;
    local_path(info.get(..u32_at(info, 0)?)?)
}

/// True when `target` is one of `sources` or inside one, compared without case as Windows does.
fn is_inside(target: &str, sources: &[PathBuf]) -> bool {
    let target: PathBuf = PathBuf::from(target.to_lowercase());
    sources
        .iter()
        .any(|source| target.starts_with(source.to_string_lossy().to_lowercase()))
}

/// True for a shortcut to one of `sources`, or into one, whose target is surely gone.
fn names_erased_source(shortcut: &Path, sources: &[PathBuf]) -> bool {
    let is_link: bool = shortcut
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(LINK_EXTENSION));
    let small: bool = fs::metadata(shortcut).is_ok_and(|metadata| metadata.len() <= MAX_LINK_BYTES);
    if !is_link || !small {
        return false;
    }
    // An unreadable or malformed shortcut is left alone.
    let Some(target) = fs::read(shortcut).ok().as_deref().and_then(link_target) else {
        return false;
    };
    is_inside(&target, sources) && matches!(Path::new(&target).try_exists(), Ok(false))
}

/// The shortcuts in `recent` that point to erased `sources` or to what they held.
pub fn stale_shortcuts(recent: &Path, sources: &[PathBuf]) -> io::Result<Vec<PathBuf>> {
    if sources.is_empty() || !recent.is_dir() {
        return Ok(Vec::new());
    }
    let mut stale: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(recent)? {
        let path: PathBuf = entry?.path();
        if names_erased_source(&path, sources) {
            stale.push(path);
        }
    }
    Ok(stale)
}

/// Removes the shortcuts `stale_shortcuts` finds; returns how many went. The others still go when
/// one cannot be deleted, say held open by Windows. The log is not encrypted, so it only gets how
/// many stayed and why: a shortcut is named after the imported file.
pub fn remove_stale_shortcuts(recent: &Path, sources: &[PathBuf]) -> io::Result<usize> {
    let stale: Vec<PathBuf> = stale_shortcuts(recent, sources)?;
    let failures: Vec<io::ErrorKind> = stale
        .iter()
        .filter_map(|shortcut| fs::remove_file(shortcut).err())
        .map(|error| error.kind())
        .collect();
    if !failures.is_empty() {
        journal::error(&format!(
            "could not remove {} Recent shortcuts: {failures:?}",
            failures.len()
        ));
    }
    Ok(stale.len() - failures.len())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fs::File;
    use std::os::windows::fs::OpenOptionsExt;

    use super::*;
    use fortress_core::testing::{ScratchDir, TestResult};

    const FILE_SHARE_READ: u32 = 1;
    const ANSI_INFO_HEADER_SIZE: u32 = 0x1C;

    fn little_endian(value: usize) -> Result<[u8; 4], Box<dyn std::error::Error>> {
        Ok(u32::try_from(value)?.to_le_bytes())
    }

    /// A `LinkInfo` with a local base path, in ANSI and, when `unicode`, in UTF-16 too; the
    /// suffix is empty.
    fn link_info(path: &str, unicode: bool) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let header_size: usize = if unicode {
            UNICODE_INFO_HEADER_SIZE
        } else {
            usize::try_from(ANSI_INFO_HEADER_SIZE)?
        };
        let ansi_base: usize = header_size;
        let ansi_suffix: usize = ansi_base + path.len() + 1;
        let unicode_base: usize = ansi_suffix + 1;
        let wide: Vec<u8> = path.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let unicode_suffix: usize = unicode_base + wide.len() + 2;
        let mut fields: Vec<usize> = vec![
            header_size,
            VOLUME_ID_AND_LOCAL_BASE_PATH,
            0,
            ansi_base,
            0,
            ansi_suffix,
        ];
        if unicode {
            fields.extend([unicode_base, unicode_suffix]);
        }
        let mut body: Vec<u8> = Vec::new();
        for field in fields {
            body.extend(little_endian(field)?);
        }
        // UTF-8 stands in for the code page: either way a non-ASCII byte shows.
        body.extend(path.bytes());
        body.extend([0, 0]);
        if unicode {
            body.extend(&wide);
            body.extend([0, 0, 0, 0]);
        }
        let mut info: Vec<u8> = little_endian(body.len() + 4)?.to_vec();
        info.extend(body);
        Ok(info)
    }

    /// The bytes of a shortcut to `path`, as Explorer writes them: an ID list, then the `LinkInfo`.
    pub fn shortcut_bytes(
        path: &str,
        unicode: bool,
    ) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut bytes: Vec<u8> = little_endian(LINK_HEADER_SIZE)?.to_vec();
        bytes.extend(LINK_CLSID);
        bytes.extend(little_endian(HAS_LINK_TARGET_ID_LIST | HAS_LINK_INFO)?);
        bytes.resize(LINK_HEADER_SIZE, 0);
        bytes.extend(3_u16.to_le_bytes());
        bytes.extend([1, 2, 3]);
        bytes.extend(link_info(path, unicode)?);
        Ok(bytes)
    }

    #[test]
    fn link_target_reads_the_ansi_and_the_unicode_local_path() -> TestResult {
        let path: &str = r"C:\Users\me\Pictures\holiday.jpg";
        assert_eq!(
            link_target(&shortcut_bytes(path, false)?).as_deref(),
            Some(path)
        );
        assert_eq!(
            link_target(&shortcut_bytes(path, true)?).as_deref(),
            Some(path)
        );
        Ok(())
    }

    #[test]
    fn link_target_of_a_non_ascii_path_reads_only_its_unicode_form() -> TestResult {
        let path: &str = r"C:\Users\me\Été\photo.jpg";
        assert_eq!(link_target(&shortcut_bytes(path, false)?), None);
        assert_eq!(
            link_target(&shortcut_bytes(path, true)?).as_deref(),
            Some(path)
        );
        Ok(())
    }

    #[test]
    fn link_target_of_malformed_bytes_is_none() -> TestResult {
        let whole: Vec<u8> = shortcut_bytes(r"C:\a.txt", true)?;
        let mut wrong_class: Vec<u8> = whole.clone();
        wrong_class[4] ^= 1;
        let cases: [&[u8]; 4] = [
            &[],
            &whole[..LINK_HEADER_SIZE],
            &whole[..whole.len() - 6],
            &wrong_class,
        ];
        assert_eq!(cases.map(link_target), [None, None, None, None]);
        Ok(())
    }

    #[test]
    fn link_target_with_an_offset_past_the_link_info_is_none() -> TestResult {
        let mut bytes: Vec<u8> = shortcut_bytes(r"C:\a.txt", false)?;
        let base_offset: usize = LINK_HEADER_SIZE + 5 + LOCAL_BASE_PATH_OFFSET;
        bytes[base_offset..base_offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(link_target(&bytes), None);
        Ok(())
    }

    /// A Recent folder holding shortcuts to `targets`, named in order.
    fn recent_with(
        scratch: &ScratchDir,
        targets: &[&Path],
    ) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let recent: PathBuf = scratch.0.join("Recent");
        fs::create_dir_all(&recent)?;
        for (number, target) in targets.iter().enumerate() {
            let bytes: Vec<u8> = shortcut_bytes(&target.to_string_lossy(), true)?;
            fs::write(recent.join(format!("{number}.lnk")), bytes)?;
        }
        Ok(recent)
    }

    #[test]
    fn remove_stale_shortcuts_removes_only_those_to_erased_imported_items() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let imported: PathBuf = scratch.0.join("Imported");
        let kept: PathBuf = scratch.0.join("Imported").join("kept.txt");
        fs::create_dir_all(&imported)?;
        fs::write(&kept, b"failed to import, so kept")?;
        let erased_file: PathBuf = imported.join("Sub").join("gone.jpg");
        let unrelated: PathBuf = scratch.0.join("Elsewhere").join("gone.jpg");
        let recent: PathBuf = recent_with(
            &scratch,
            &[&erased_file, &kept, &unrelated, &imported.join("GONE.TXT")],
        )?;
        fs::write(recent.join("notes.txt"), b"not a shortcut")?;
        let removed: usize = remove_stale_shortcuts(&recent, &[imported])?;
        let mut left: Vec<String> = fs::read_dir(&recent)?
            .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
            .collect::<io::Result<_>>()?;
        left.sort();
        assert_eq!(removed, 2);
        assert_eq!(left, ["1.lnk", "2.lnk", "notes.txt"]);
        Ok(())
    }

    /// Windows refuses to delete a file another program holds open without sharing deletion.
    #[test]
    fn remove_stale_shortcuts_goes_on_past_one_it_cannot_delete() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let imported: PathBuf = scratch.0.join("Imported");
        let recent: PathBuf = recent_with(
            &scratch,
            &[
                &imported.join("a.jpg"),
                &imported.join("b.jpg"),
                &imported.join("c.jpg"),
            ],
        )?;
        let held: PathBuf = recent.join("private-name.lnk");
        fs::rename(recent.join("1.lnk"), &held)?;
        let log: PathBuf = scratch.0.join("fortress.log");
        journal::init(log.clone())?;
        let holder: File = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&held)?;
        let removed: usize = remove_stale_shortcuts(&recent, &[imported])?;
        drop(holder);
        let log: String = fs::read_to_string(log)?;
        assert_eq!(removed, 2);
        assert!(log.contains("could not remove 1 Recent shortcuts"));
        assert!(!log.contains("private-name"));
        assert_eq!(fs::read_dir(&recent)?.count(), 1);
        assert!(held.exists());
        Ok(())
    }

    #[test]
    fn stale_shortcuts_without_sources_or_folder_is_empty() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let gone: PathBuf = scratch.0.join("gone.txt");
        let recent: PathBuf = recent_with(&scratch, &[&gone])?;
        assert!(stale_shortcuts(&recent, &[]).map(|found| found.is_empty())?);
        assert!(
            stale_shortcuts(&scratch.0.join("missing"), &[gone]).map(|found| found.is_empty())?
        );
        Ok(())
    }
}
