//! Reads when a JPEG photo was taken from its Exif block. Every read is bounds-checked: damaged
//! or hostile bytes give `None`, never a panic.

const START_OF_IMAGE: [u8; 2] = [0xFF, 0xD8];
const MARKER_PREFIX: u8 = 0xFF;
const APP1: u8 = 0xE1;
/// Start of scan and end of image: no Exif block comes after either.
const LAST_HEADER_MARKERS: [u8; 2] = [0xDA, 0xD9];
const EXIF_SIGNATURE: &[u8] = b"Exif\0\0";
const TIFF_MAGIC: u16 = 42;
const ENTRY_BYTES: usize = 12;
const TAG_DATE_TIME: u16 = 0x0132;
const TAG_EXIF_IFD: u16 = 0x8769;
const TAG_DATE_TIME_ORIGINAL: u16 = 0x9003;
const TYPE_ASCII: u16 = 2;
/// "YYYY:MM:DD HH:MM:SS"
const DATE_LENGTH: usize = 19;

/// The Exif date the photo was taken, as "YYYY-MM-DDTHH:MM:SS" in the camera's local time;
/// `None` when `bytes` is not a JPEG or holds no valid date.
#[must_use]
pub fn date_taken(bytes: &[u8]) -> Option<String> {
    if !bytes.starts_with(&START_OF_IMAGE) {
        return None;
    }
    let mut position: usize = START_OF_IMAGE.len();
    loop {
        let segment: Segment<'_> = Segment::at(bytes, position)?;
        if segment.marker == APP1
            && let Some(tiff) = segment.body.strip_prefix(EXIF_SIGNATURE)
            && let Some(date) = Tiff::new(tiff).and_then(|tiff| tiff.date())
        {
            return Some(date);
        }
        position = segment.end;
    }
}

struct Segment<'a> {
    marker: u8,
    body: &'a [u8],
    end: usize,
}

impl<'a> Segment<'a> {
    /// The header segment starting at `position`; `None` once the image data starts.
    fn at(bytes: &'a [u8], position: usize) -> Option<Self> {
        let &[prefix, marker, high, low]: &[u8] = bytes.get(position..position + 4)? else {
            return None;
        };
        if prefix != MARKER_PREFIX || LAST_HEADER_MARKERS.contains(&marker) {
            return None;
        }
        // The length counts its own two bytes.
        let length: usize = usize::from(u16::from_be_bytes([high, low])).checked_sub(2)?;
        let start: usize = position + 4;
        let body: &[u8] = bytes.get(start..start + length)?;
        Some(Self {
            marker,
            body,
            end: start + length,
        })
    }
}

/// A TIFF structure; its offsets count from its first byte.
struct Tiff<'a> {
    bytes: &'a [u8],
    little_endian: bool,
}

impl<'a> Tiff<'a> {
    fn new(bytes: &'a [u8]) -> Option<Self> {
        let little_endian: bool = match bytes.get(..2)? {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        let tiff: Tiff<'_> = Self {
            bytes,
            little_endian,
        };
        (tiff.u16_at(2)? == TIFF_MAGIC).then_some(tiff)
    }

    fn u16_at(&self, offset: usize) -> Option<u16> {
        let pair: [u8; 2] = self.bytes.get(offset..offset + 2)?.try_into().ok()?;
        Some(if self.little_endian {
            u16::from_le_bytes(pair)
        } else {
            u16::from_be_bytes(pair)
        })
    }

    fn u32_at(&self, offset: usize) -> Option<usize> {
        let quad: [u8; 4] = self.bytes.get(offset..offset + 4)?.try_into().ok()?;
        let value: u32 = if self.little_endian {
            u32::from_le_bytes(quad)
        } else {
            u32::from_be_bytes(quad)
        };
        usize::try_from(value).ok()
    }

    /// `DateTimeOriginal` from the Exif directory, else `DateTime` from the first directory.
    fn date(&self) -> Option<String> {
        let first: usize = self.u32_at(4)?;
        let original: Option<String> = self
            .entry(first, TAG_EXIF_IFD)
            .and_then(|entry| self.u32_at(entry + 8))
            .and_then(|exif| self.entry(exif, TAG_DATE_TIME_ORIGINAL))
            .and_then(|entry| self.ascii_date(entry));
        original.or_else(|| {
            self.entry(first, TAG_DATE_TIME)
                .and_then(|entry| self.ascii_date(entry))
        })
    }

    /// Offset of the entry tagged `tag` in the directory at `directory`.
    fn entry(&self, directory: usize, tag: u16) -> Option<usize> {
        let count: usize = usize::from(self.u16_at(directory)?);
        (0..count)
            .map(|index| directory + 2 + index * ENTRY_BYTES)
            .find(|&entry| self.u16_at(entry) == Some(tag))
    }

    /// An ASCII value longer than four bytes lives at the offset the entry holds.
    fn ascii_date(&self, entry: usize) -> Option<String> {
        if self.u16_at(entry + 2)? != TYPE_ASCII || self.u32_at(entry + 4)? < DATE_LENGTH {
            return None;
        }
        let start: usize = self.u32_at(entry + 8)?;
        parse_date(self.bytes.get(start..start.checked_add(DATE_LENGTH)?)?)
    }
}

/// "2024:05:01 13:45:00" to "2024-05-01T13:45:00"; out-of-range parts give `None`.
fn parse_date(text: &[u8]) -> Option<String> {
    let text: &str = std::str::from_utf8(text).ok()?;
    let number = |range: std::ops::Range<usize>| -> Option<u32> {
        let digits: &str = text.get(range)?;
        digits
            .bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| digits.parse().ok())?
    };
    let separators: [(usize, u8); 5] = [(4, b':'), (7, b':'), (10, b' '), (13, b':'), (16, b':')];
    if !separators
        .iter()
        .all(|(at, separator)| text.as_bytes().get(*at) == Some(separator))
    {
        return None;
    }
    let (year, month, day): (u32, u32, u32) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second): (u32, u32, u32) =
        (number(11..13)?, number(14..16)?, number(17..19)?);
    let valid: bool = year > 0
        && (1..=12).contains(&month)
        && (1..=31).contains(&day)
        && hour < 24
        && minute < 60
        && second < 60;
    valid.then(|| format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}"))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const ORIGINAL: &[u8; 20] = b"2021:07:04 09:30:15\0";
    const CHANGED: &[u8; 20] = b"2023:01:02 03:04:05\0";

    /// TIFF bytes in either byte order: IFD0 at 8 with `DateTime` and, when `original` is set,
    /// an Exif directory holding `DateTimeOriginal`.
    fn tiff(little_endian: bool, original: Option<&[u8; 20]>) -> Vec<u8> {
        let u16_bytes = |value: u16| {
            if little_endian {
                value.to_le_bytes()
            } else {
                value.to_be_bytes()
            }
        };
        let u32_bytes = |value: u32| {
            if little_endian {
                value.to_le_bytes()
            } else {
                value.to_be_bytes()
            }
        };
        let entry = |tag: u16, kind: u16, count: u32, value: u32| -> Vec<u8> {
            [
                &u16_bytes(tag)[..],
                &u16_bytes(kind),
                &u32_bytes(count),
                &u32_bytes(value),
            ]
            .concat()
        };
        // Layout: header 8, IFD0 (2 + 2 entries + 4) = 30 -> 38, DateTime 20 -> 58, Exif IFD
        // (2 + 1 entry + 4) = 18 -> 76, DateTimeOriginal 20.
        let order: &[u8] = if little_endian { b"II" } else { b"MM" };
        let mut bytes: Vec<u8> = [order, &u16_bytes(TIFF_MAGIC), &u32_bytes(8)].concat();
        bytes.extend(u16_bytes(2));
        bytes.extend(entry(TAG_DATE_TIME, TYPE_ASCII, 20, 38));
        let exif_tag: u16 = if original.is_some() { TAG_EXIF_IFD } else { 0 };
        bytes.extend(entry(exif_tag, 4, 1, 58));
        bytes.extend(u32_bytes(0));
        bytes.extend(CHANGED);
        bytes.extend(u16_bytes(1));
        bytes.extend(entry(TAG_DATE_TIME_ORIGINAL, TYPE_ASCII, 20, 76));
        bytes.extend(u32_bytes(0));
        bytes.extend(original.unwrap_or(&[0; 20]));
        bytes
    }

    fn segment(marker: u8, body: &[u8]) -> Vec<u8> {
        let length: [u8; 2] = u16::try_from(body.len() + 2)
            .unwrap_or(u16::MAX)
            .to_be_bytes();
        [&[MARKER_PREFIX, marker][..], &length, body].concat()
    }

    /// A JPEG header with an XMP-like APP1 first, then the Exif APP1, then image data.
    fn jpeg(tiff: &[u8]) -> Vec<u8> {
        [
            &START_OF_IMAGE[..],
            &segment(0xE0, b"JFIF\0"),
            &segment(APP1, b"http://ns.adobe.com/xap/1.0/\0"),
            &segment(APP1, &[EXIF_SIGNATURE, tiff].concat()),
            &segment(0xDA, b"scan"),
        ]
        .concat()
    }

    /// A small JPEG header taken on 2021-07-04 at 09:30:15.
    #[must_use]
    pub fn photo() -> Vec<u8> {
        jpeg(&tiff(true, Some(ORIGINAL)))
    }

    #[test]
    fn date_taken_prefers_date_time_original_in_both_byte_orders() {
        let dates: [Option<String>; 2] =
            [true, false].map(|little| date_taken(&jpeg(&tiff(little, Some(ORIGINAL)))));
        assert_eq!(
            dates,
            [
                Some("2021-07-04T09:30:15".to_owned()),
                Some("2021-07-04T09:30:15".to_owned())
            ]
        );
    }

    #[test]
    fn date_taken_falls_back_to_date_time_without_an_exif_directory() {
        let dates: [Option<String>; 2] =
            [true, false].map(|little| date_taken(&jpeg(&tiff(little, None))));
        assert_eq!(
            dates,
            [
                Some("2023-01-02T03:04:05".to_owned()),
                Some("2023-01-02T03:04:05".to_owned())
            ]
        );
    }

    #[test]
    fn date_taken_without_exif_or_jpeg_is_none() {
        let no_exif: Vec<u8> = [&START_OF_IMAGE[..], &segment(0xDA, b"scan")].concat();
        let results: [Option<String>; 4] =
            [&no_exif[..], b"\x89PNG\r\n", b"", b"\xFF"].map(date_taken);
        assert_eq!(results, [None, None, None, None]);
    }

    #[test]
    fn date_taken_of_every_truncation_is_none() {
        let bytes: Vec<u8> = jpeg(&tiff(true, Some(ORIGINAL)));
        let exif_end: usize = bytes.len() - segment(0xDA, b"scan").len();
        assert!((0..exif_end).all(|end| date_taken(&bytes[..end]).is_none()));
    }

    #[test]
    fn date_taken_of_corrupted_bytes_never_panics_and_gives_a_valid_date_or_none() {
        let bytes: Vec<u8> = jpeg(&tiff(false, Some(ORIGINAL)));
        let corrupted = (0..bytes.len()).flat_map(|at| {
            [0x00, 0xFF, 0x80].map(|value| {
                let mut copy: Vec<u8> = bytes.clone();
                copy[at] = value;
                date_taken(&copy)
            })
        });
        assert!(corrupted.flatten().all(|date| date.len() == DATE_LENGTH));
    }

    #[test]
    fn date_taken_with_offsets_past_the_end_is_none() {
        let mut bytes: Vec<u8> = tiff(true, Some(ORIGINAL));
        bytes[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(date_taken(&jpeg(&bytes)), None);
    }

    #[test]
    fn parse_date_rejects_out_of_range_or_malformed_dates() {
        let results: [Option<String>; 9] = [
            &b"0000:00:00 00:00:00"[..],
            b"2021:13:01 00:00:00",
            b"2021:01:32 00:00:00",
            b"2021:01:01 24:00:00",
            b"2021:01:01 00:60:00",
            b"2021-01-01 00:00:00",
            b"2021:01:01 0a:00:00",
            b"    :  :     :  :  ",
            "2021:01:01 00:00:\u{e9}".as_bytes(),
        ]
        .map(parse_date);
        assert!(results.iter().all(Option::is_none));
    }

    #[test]
    fn parse_date_accepts_the_last_valid_values() {
        assert_eq!(
            parse_date(b"9999:12:31 23:59:59"),
            Some("9999-12-31T23:59:59".to_owned())
        );
    }
}
