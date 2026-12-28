//! The Mark of the Web: the `Zone.Identifier` stream Windows keeps next to a downloaded file, so
//! that programs warn before opening it. Kept with an imported file and written back on export.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Far past any mark Windows writes (a few hundred bytes): a longer stream is not read.
#[cfg(windows)]
const MAX_STREAM_BYTES: u64 = 4096;
/// Longest address kept; a longer one is dropped, and the zone kept without it.
const MAX_URL_CHARS: usize = 2048;
const SECTION: &str = "[ZoneTransfer]";
/// The highest zone, Restricted sites.
const MAX_ZONE_ID: u8 = 4;
/// Internet: what a file from someone else counts as at least.
const INTERNET: u8 = 3;

/// What Fortress keeps of a file's mark: the zone it came from and, when known, where from.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Zone {
    /// 0 this computer, 1 intranet, 2 trusted sites, 3 Internet, 4 restricted sites.
    pub zone_id: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub referrer_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_url: Option<String>,
}

impl Zone {
    /// This zone for a file that came from someone else: Internet at least.
    #[must_use]
    pub fn from_elsewhere(self) -> Self {
        Self {
            zone_id: self.zone_id.max(INTERNET),
            ..self
        }
    }

    /// What a file from someone else has when it came with no mark.
    #[must_use]
    pub const fn internet() -> Self {
        Self {
            zone_id: INTERNET,
            referrer_url: None,
            host_url: None,
        }
    }

    #[must_use]
    pub fn without_addresses(self) -> Self {
        Self {
            zone_id: self.zone_id,
            referrer_url: None,
            host_url: None,
        }
    }

    /// The stream's text, as Windows writes it.
    #[cfg(any(windows, test))]
    fn text(&self) -> String {
        let lines: [Option<String>; 4] = [
            Some(SECTION.to_owned()),
            Some(format!("ZoneId={}", self.zone_id)),
            self.referrer_url
                .as_ref()
                .map(|url| format!("ReferrerUrl={url}")),
            self.host_url.as_ref().map(|url| format!("HostUrl={url}")),
        ];
        lines
            .into_iter()
            .flatten()
            .map(|line| line + "\r\n")
            .collect()
    }
}

/// An address as it may be written back: one line of printable text, not too long, that held
/// no byte the decoding had to replace.
fn url(value: &str) -> Option<String> {
    let usable: bool = !value.is_empty()
        && value.chars().count() <= MAX_URL_CHARS
        && !value
            .chars()
            .any(|c| c.is_control() || c == char::REPLACEMENT_CHARACTER);
    usable.then(|| value.to_owned())
}

/// The stream's text: UTF-8, with or without its byte order mark, or UTF-16 after its mark. A
/// byte that is not UTF-8 becomes U+FFFD, so it spoils its own line only.
fn decode(bytes: &[u8]) -> Option<String> {
    match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [0xEF, 0xBB, 0xBF, rest @ ..] => Some(String::from_utf8_lossy(rest).into_owned()),
        _ => Some(String::from_utf8_lossy(bytes).into_owned()),
    }
}

/// UTF-16 text, each unit read from two bytes by `unit`; `None` when it is not valid UTF-16.
fn utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> Option<String> {
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().copied().map(unit).collect();
    String::from_utf16(&units).ok()
}

/// The zone in a stream's bytes; `None` unless it is text with a `[ZoneTransfer]` section that
/// gives a known `ZoneId`. Other keys and sections are dropped, and so is an address that is not
/// clean text.
#[must_use]
pub fn parse(bytes: &[u8]) -> Option<Zone> {
    let text: String = decode(bytes)?;
    let mut in_section: bool = false;
    let mut zone: Option<u8> = None;
    let (mut referrer_url, mut host_url): (Option<String>, Option<String>) = (None, None);
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_section = line.eq_ignore_ascii_case(SECTION);
            continue;
        }
        let Some((key, value)): Option<(&str, &str)> = line.split_once('=') else {
            continue;
        };
        if !in_section {
            continue;
        }
        match key.trim() {
            "ZoneId" => zone = value.trim().parse::<u8>().ok(),
            "ReferrerUrl" => referrer_url = url(value.trim()),
            "HostUrl" => host_url = url(value.trim()),
            _ => {}
        }
    }
    Some(Zone {
        zone_id: zone.filter(|id| *id <= MAX_ZONE_ID)?,
        referrer_url,
        host_url,
    })
}

/// The mark a file keeps given what reading its stream gave: none without a stream, else the
/// stream's zone, or Internet without addresses when the stream could not be read or understood.
/// A mark that cannot be read still says the file came from elsewhere.
#[cfg(any(windows, test))]
fn mark_of(stream: io::Result<Vec<u8>>) -> Option<Zone> {
    let unread: Zone = Zone {
        zone_id: INTERNET,
        referrer_url: None,
        host_url: None,
    };
    match stream {
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::InvalidFilename
            ) =>
        {
            None
        }
        Err(error) => {
            crate::journal::error(&format!("could not read the mark of a file: {error}"));
            Some(unread)
        }
        Ok(bytes) if u64::try_from(bytes.len()).map_or(true, |size| size > MAX_STREAM_BYTES) => {
            Some(unread)
        }
        Ok(bytes) => Some(parse(&bytes).unwrap_or(unread)),
    }
}

#[cfg(windows)]
fn stream_of(path: &Path) -> std::path::PathBuf {
    let mut name: std::ffi::OsString = path.as_os_str().to_owned();
    name.push(":Zone.Identifier");
    std::path::PathBuf::from(name)
}

/// The mark of the file at `path`; `None` when it has none (see `mark_of`). A drive that keeps
/// no streams (FAT) refuses the stream's name, which counts as none.
#[cfg(windows)]
#[must_use]
pub fn read(path: &Path) -> Option<Zone> {
    use std::io::Read;
    let mut bytes: Vec<u8> = Vec::new();
    let stream: io::Result<Vec<u8>> = std::fs::File::open(stream_of(path))
        .and_then(|stream| stream.take(MAX_STREAM_BYTES + 1).read_to_end(&mut bytes))
        .map(|_| bytes);
    mark_of(stream)
}

/// Only Windows keeps a mark.
#[cfg(not(windows))]
#[must_use]
pub fn read(_path: &Path) -> Option<Zone> {
    None
}

/// Marks the file at `path` with `zone`, replacing any mark it had.
#[cfg(windows)]
pub fn write(path: &Path, zone: &Zone) -> io::Result<()> {
    std::fs::write(stream_of(path), zone.text())
}

/// Only Windows keeps a mark.
#[cfg(not(windows))]
pub fn write(_path: &Path, _zone: &Zone) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn internet(referrer_url: Option<&str>, host_url: Option<&str>) -> Zone {
        Zone {
            zone_id: 3,
            referrer_url: referrer_url.map(str::to_owned),
            host_url: host_url.map(str::to_owned),
        }
    }

    #[test]
    fn parse_reads_the_zone_and_the_addresses_windows_writes() {
        let stream: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\nReferrerUrl=https://example.com/\r\nHostUrl=https://example.com/a.zip\r\n";
        assert_eq!(
            parse(stream),
            Some(internet(
                Some("https://example.com/"),
                Some("https://example.com/a.zip")
            ))
        );
    }

    #[test]
    fn parse_keeps_the_zone_alone_and_drops_other_keys_and_sections() {
        let stream: &[u8] =
            b"[Other]\nZoneId=0\n[ZoneTransfer]\nLastWriterPackageFamilyName=x\nZoneId=3\n";
        assert_eq!(parse(stream), Some(internet(None, None)));
    }

    #[test]
    fn parse_refuses_a_stream_without_a_known_zone() {
        let refused: [Option<Zone>; 6] = [
            &b""[..],
            b"ZoneId=3",
            b"[ZoneTransfer]\r\nZoneId=5\r\n",
            b"[ZoneTransfer]\r\nZoneId=-1\r\n",
            b"[ZoneTransfer]\r\nZoneId=three\r\n",
            b"[ZoneTransfer]\xff\xfe\r\nZoneId=3\r\n",
        ]
        .map(parse);
        assert_eq!(refused, [None, None, None, None, None, None]);
    }

    #[test]
    fn parse_drops_an_address_too_long_or_holding_a_control_character() {
        let stream: String = format!(
            "[ZoneTransfer]\nZoneId=3\nReferrerUrl={}\nHostUrl=https://a/\u{7}b\n",
            "a".repeat(MAX_URL_CHARS + 1)
        );
        assert_eq!(parse(stream.as_bytes()), Some(internet(None, None)));
    }

    fn utf16_stream(text: &str, unit: fn(u16) -> [u8; 2], mark: [u8; 2]) -> Vec<u8> {
        mark.into_iter()
            .chain(text.encode_utf16().flat_map(unit))
            .collect()
    }

    const WINDOWS_TEXT: &str = "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://example.com/a\r\n";

    #[test]
    fn parse_reads_utf8_after_its_byte_order_mark_and_utf16_of_either_order() {
        let streams: [Vec<u8>; 3] = [
            [&[0xEF, 0xBB, 0xBF][..], WINDOWS_TEXT.as_bytes()].concat(),
            utf16_stream(WINDOWS_TEXT, u16::to_le_bytes, [0xFF, 0xFE]),
            utf16_stream(WINDOWS_TEXT, u16::to_be_bytes, [0xFE, 0xFF]),
        ];
        let expected: Option<Zone> = Some(internet(None, Some("https://example.com/a")));
        assert_eq!(
            streams.map(|stream| parse(&stream)),
            [expected.clone(), expected.clone(), expected]
        );
    }

    #[test]
    fn parse_drops_an_address_that_is_not_utf8_and_keeps_the_zone() {
        let stream: &[u8] =
            b"[ZoneTransfer]\r\nZoneId=3\r\nReferrerUrl=https://r/\r\nHostUrl=https://\xff/\r\n";
        assert_eq!(parse(stream), Some(internet(Some("https://r/"), None)));
    }

    #[test]
    fn mark_of_a_stream_not_understood_too_long_or_unreadable_is_internet_without_addresses() {
        let too_long: Vec<u8> = [
            WINDOWS_TEXT.as_bytes(),
            &vec![b' '; usize::try_from(MAX_STREAM_BYTES).unwrap_or(4096)],
        ]
        .concat();
        let marks: [Option<Zone>; 4] = [
            Ok(b"[ZoneTransfer]\r\nZoneId=9\r\n".to_vec()),
            Ok(utf16_stream("\u{0}", u16::to_le_bytes, [0xFF, 0xFE])[..3].to_vec()),
            Ok(too_long),
            Err(io::Error::other("denied")),
        ]
        .map(mark_of);
        let unread: Option<Zone> = Some(internet(None, None));
        assert_eq!(
            marks,
            [unread.clone(), unread.clone(), unread.clone(), unread]
        );
    }

    #[test]
    fn mark_of_a_missing_stream_or_a_drive_without_streams_is_none() {
        let marks: [Option<Zone>; 2] = [io::ErrorKind::NotFound, io::ErrorKind::InvalidFilename]
            .map(|kind| mark_of(Err(io::Error::from(kind))));
        assert_eq!(marks, [None, None]);
    }

    #[test]
    fn text_is_read_back_as_the_same_zone() {
        let zone: Zone = internet(Some("https://example.com/"), None);
        assert_eq!(parse(zone.text().as_bytes()), Some(zone));
    }

    #[test]
    fn from_elsewhere_raises_a_local_zone_to_internet_and_keeps_a_higher_one() {
        let zones: [u8; 3] = [0, 3, 4].map(|zone_id| {
            Zone {
                zone_id,
                referrer_url: None,
                host_url: None,
            }
            .from_elsewhere()
            .zone_id
        });
        assert_eq!(zones, [3, 3, 4]);
    }

    #[cfg(windows)]
    #[test]
    fn write_then_read_gives_the_zone_back_and_a_file_without_a_stream_has_none()
    -> crate::testing::TestResult {
        let scratch: crate::testing::ScratchDir = crate::testing::ScratchDir::new()?;
        let marked: std::path::PathBuf = scratch.0.join("marked.txt");
        let plain: std::path::PathBuf = scratch.0.join("plain.txt");
        std::fs::write(&marked, b"a")?;
        std::fs::write(&plain, b"b")?;
        let zone: Zone = internet(Some("https://example.com/"), Some("https://example.com/a"));
        write(&marked, &zone)?;
        assert_eq!((read(&marked), read(&plain)), (Some(zone), None));
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn read_of_a_stream_past_its_size_limit_gives_internet_without_addresses()
    -> crate::testing::TestResult {
        let scratch: crate::testing::ScratchDir = crate::testing::ScratchDir::new()?;
        let path: std::path::PathBuf = scratch.0.join("big.txt");
        std::fs::write(&path, b"a")?;
        let padding: String = "x".repeat(usize::try_from(MAX_STREAM_BYTES)?);
        std::fs::write(
            stream_of(&path),
            format!("[ZoneTransfer]\r\nZoneId=3\r\n; {padding}"),
        )?;
        assert_eq!(read(&path), Some(internet(None, None)));
        Ok(())
    }
}
