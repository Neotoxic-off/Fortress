//! Removes location, camera and other descriptive metadata from JPEG, PNG and WebP photos
//! without decoding them: whole metadata blocks are dropped and every other byte is kept as is.
//! Anything after the end of the image (a motion photo's video, an extra preview) goes too.

/// The MIME types `strip` reads.
pub const PHOTO_TYPES: [&str; 3] = ["image/jpeg", "image/png", "image/webp"];

const MARKER: u8 = 0xFF;
const SOI: u8 = 0xD8;
const EOI: u8 = 0xD9;
const SOS: u8 = 0xDA;
const APP0: u8 = 0xE0;
const APP1: u8 = 0xE1;
const APP2: u8 = 0xE2;
/// Adobe's segment, which says how the colors are stored.
const APP14: u8 = 0xEE;
const APP15: u8 = 0xEF;
const COM: u8 = 0xFE;
const EXIF_SIGNATURE: &[u8] = b"Exif\0\0";
const ICC_SIGNATURE: &[u8] = b"ICC_PROFILE\0";
const JFIF_SIGNATURE: &[u8] = b"JFIF\0";
const ADOBE_SIGNATURE: &[u8] = b"Adobe";
const ORIENTATION_TAG: u16 = 0x0112;
const SHORT_TYPE: u16 = 3;
const IFD_ENTRY_SIZE: usize = 12;

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
/// The image itself, its colors, transparency, density and animation; every other chunk goes.
const PNG_KEPT: [&[u8]; 16] = [
    b"IHDR", b"PLTE", b"IDAT", b"IEND", b"tRNS", b"gAMA", b"cHRM", b"sRGB", b"iCCP", b"cICP",
    b"sBIT", b"bKGD", b"pHYs", b"acTL", b"fcTL", b"fdAT",
];
const PNG_END: &[u8] = b"IEND";
/// Length, type and CRC around a PNG chunk's data.
const PNG_CHUNK_OVERHEAD: usize = 12;

const WEBP_HEADER_SIZE: usize = 12;
/// The image, its alpha, animation and color profile; every other chunk goes.
const WEBP_KEPT: [&[u8]; 7] = [
    b"VP8 ", b"VP8L", b"VP8X", b"ALPH", b"ANIM", b"ANMF", b"ICCP",
];
const WEBP_EXTENDED: &[u8] = b"VP8X";
/// The chunks that hold or announce the image; a WebP with none of them shows nothing.
const WEBP_IMAGE: [&[u8]; 3] = [b"VP8 ", b"VP8L", WEBP_EXTENDED];
/// The VP8X flags that announce EXIF and XMP chunks.
const WEBP_METADATA_FLAGS: u8 = 0x08 | 0x04;

/// The photo without its metadata; `None` when it is not a JPEG, PNG or WebP that can be read to
/// its end, so it must not be called cleaned.
#[must_use]
pub fn strip(photo: &[u8]) -> Option<Vec<u8>> {
    if photo.starts_with(&[MARKER, SOI]) {
        strip_jpeg(photo)
    } else if photo.starts_with(&PNG_SIGNATURE) {
        strip_png(photo)
    } else if photo.get(..4) == Some(b"RIFF") && photo.get(8..12) == Some(b"WEBP") {
        strip_webp(photo)
    } else {
        None
    }
}

fn read_u16_be(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        bytes.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn read_u32(bytes: &[u8], at: usize, big_endian: bool) -> Option<usize> {
    let raw: [u8; 4] = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
    let value: u32 = if big_endian {
        u32::from_be_bytes(raw)
    } else {
        u32::from_le_bytes(raw)
    };
    usize::try_from(value).ok()
}

/// The marker at `position`, after any fill bytes, and where its segment starts.
fn next_marker(photo: &[u8], position: usize) -> Option<(u8, usize)> {
    if *photo.get(position)? != MARKER {
        return None;
    }
    let skipped: usize = photo
        .get(position..)?
        .iter()
        .take_while(|byte| **byte == MARKER)
        .count();
    let at: usize = position + skipped;
    Some((*photo.get(at)?, at + 1))
}

/// Where the entropy-coded data that starts at `start` ends: at the next marker that is neither
/// a stuffed zero nor a restart marker.
fn scan_end(photo: &[u8], start: usize) -> Option<usize> {
    photo
        .get(start..)?
        .windows(2)
        .position(|pair| pair[0] == MARKER && pair[1] != 0 && !(0xD0..=0xD7).contains(&pair[1]))
        .map(|offset| start + offset)
}

fn strip_jpeg(photo: &[u8]) -> Option<Vec<u8>> {
    let mut output: Vec<u8> = Vec::with_capacity(photo.len());
    output.extend_from_slice(&[MARKER, SOI]);
    let mut position: usize = 2;
    loop {
        let (marker, start): (u8, usize) = next_marker(photo, position)?;
        if marker == EOI {
            output.extend_from_slice(&[MARKER, EOI]);
            return Some(output);
        }
        let length: usize = usize::from(read_u16_be(photo, start)?);
        let end: usize = start.checked_add(length).filter(|_| length >= 2)?;
        let segment: &[u8] = photo.get(start - 2..end)?;
        output.extend_from_slice(&kept_segment(marker, segment));
        position = end;
        if marker == SOS {
            position = scan_end(photo, end)?;
            output.extend_from_slice(photo.get(end..position)?);
        }
    }
}

/// What stays of one segment, marker included: JFIF, color profile and Adobe segments stay,
/// Exif shrinks to the orientation, and every other application segment and comment goes.
fn kept_segment(marker: u8, segment: &[u8]) -> Vec<u8> {
    let payload: &[u8] = segment.get(4..).unwrap_or_default();
    match marker {
        APP0 if payload.starts_with(JFIF_SIGNATURE) => segment.to_vec(),
        APP14 if payload.starts_with(ADOBE_SIGNATURE) => segment.to_vec(),
        APP1 => orientation(payload).map_or_default(orientation_segment),
        APP2 if payload.starts_with(ICC_SIGNATURE) => segment.to_vec(),
        APP0..=APP15 | COM => Vec::new(),
        _ => segment.to_vec(),
    }
}

/// The Exif orientation (1 to 8) of an APP1 payload, if it has a readable one.
fn orientation(payload: &[u8]) -> Option<u16> {
    let tiff: &[u8] = payload.strip_prefix(EXIF_SIGNATURE)?;
    let big_endian: bool = match tiff.get(..2)? {
        b"MM" => true,
        b"II" => false,
        _ => return None,
    };
    let read16 = |at: usize| -> Option<u16> {
        let raw: [u8; 2] = tiff.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if big_endian {
            u16::from_be_bytes(raw)
        } else {
            u16::from_le_bytes(raw)
        })
    };
    let directory: usize = read_u32(tiff, 4, big_endian)?;
    let entries: usize = usize::from(read16(directory)?);
    (0..entries)
        .find_map(|entry| {
            let at: usize = directory.checked_add(2 + entry * IFD_ENTRY_SIZE)?;
            let is_orientation: bool =
                read16(at)? == ORIENTATION_TAG && read16(at + 2)? == SHORT_TYPE;
            is_orientation.then(|| read16(at + 8)).flatten()
        })
        .filter(|value| (1..=8).contains(value))
}

/// An APP1 segment whose Exif holds nothing but the orientation, so the photo still shows the
/// right way up.
fn orientation_segment(value: u16) -> Vec<u8> {
    let mut segment: Vec<u8> = vec![MARKER, APP1, 0, 34];
    segment.extend_from_slice(EXIF_SIGNATURE);
    // Big-endian TIFF header whose first directory follows it, with one entry and no next one.
    segment.extend_from_slice(&[b'M', b'M', 0, 42, 0, 0, 0, 8, 0, 1]);
    segment.extend_from_slice(&[0x01, 0x12, 0, 3, 0, 0, 0, 1]);
    segment.extend_from_slice(&value.to_be_bytes());
    segment.extend_from_slice(&[0; 6]);
    segment
}

fn strip_png(photo: &[u8]) -> Option<Vec<u8>> {
    let mut output: Vec<u8> = Vec::with_capacity(photo.len());
    output.extend_from_slice(&PNG_SIGNATURE);
    let mut position: usize = PNG_SIGNATURE.len();
    loop {
        let length: usize = read_u32(photo, position, true)?;
        let kind: &[u8] = photo.get(position + 4..position + 8)?;
        let end: usize = position
            .checked_add(PNG_CHUNK_OVERHEAD)?
            .checked_add(length)?;
        let chunk: &[u8] = photo.get(position..end)?;
        if PNG_KEPT.contains(&kind) {
            output.extend_from_slice(chunk);
        }
        if kind == PNG_END {
            return Some(output);
        }
        position = end;
    }
}

fn strip_webp(photo: &[u8]) -> Option<Vec<u8>> {
    let riff_end: usize = read_u32(photo, 4, false)?
        .checked_add(8)
        .filter(|end| *end >= WEBP_HEADER_SIZE)?;
    let mut has_image: bool = false;
    let mut output: Vec<u8> = Vec::with_capacity(photo.len());
    output.extend_from_slice(photo.get(..WEBP_HEADER_SIZE)?);
    let mut position: usize = WEBP_HEADER_SIZE;
    while position < riff_end {
        let kind: &[u8] = photo.get(position..position + 4)?;
        let size: usize = read_u32(photo, position + 4, false)?;
        let end: usize = position.checked_add(8)?.checked_add(size + size % 2)?;
        let chunk: &[u8] = photo.get(position..end).filter(|_| end <= riff_end)?;
        if WEBP_KEPT.contains(&kind) {
            has_image |= WEBP_IMAGE.contains(&kind);
            let flags: usize = output.len() + 8;
            output.extend_from_slice(chunk);
            if kind == WEBP_EXTENDED {
                *output.get_mut(flags)? &= !WEBP_METADATA_FLAGS;
            }
        }
        position = end;
    }
    if !has_image {
        return None;
    }
    let size: u32 = u32::try_from(output.len() - 8).ok()?;
    output[4..8].copy_from_slice(&size.to_le_bytes());
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg_segment(marker: u8, payload: &[u8]) -> Vec<u8> {
        let length: u16 = u16::try_from(payload.len() + 2).unwrap_or(u16::MAX);
        let mut segment: Vec<u8> = vec![MARKER, marker];
        segment.extend_from_slice(&length.to_be_bytes());
        segment.extend_from_slice(payload);
        segment
    }

    /// Little-endian Exif with a GPS pointer and then the orientation, as a camera writes it.
    fn exif(orientation: u16) -> Vec<u8> {
        let mut payload: Vec<u8> = EXIF_SIGNATURE.to_vec();
        payload.extend_from_slice(&[b'I', b'I', 42, 0, 8, 0, 0, 0, 2, 0]);
        payload.extend_from_slice(&[0x25, 0x88, 4, 0, 1, 0, 0, 0, 0x26, 0, 0, 0]);
        payload.extend_from_slice(&[0x12, 0x01, 3, 0, 1, 0, 0, 0]);
        payload.extend_from_slice(&orientation.to_le_bytes());
        payload.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        payload.extend_from_slice(b"48.8584N 2.2945E");
        payload
    }

    const SCAN: &[u8] = &[0x12, MARKER, 0x00, 0x34, MARKER, 0xD0, 0x56];

    fn jpeg_parts(orientation: u16) -> (Vec<u8>, Vec<u8>) {
        let jfif: Vec<u8> = jpeg_segment(APP0, b"JFIF\0\x01\x02\0\0\x01\0\x01\0\0");
        let icc: Vec<u8> = jpeg_segment(APP2, b"ICC_PROFILE\0\x01\x01profile");
        let adobe: Vec<u8> = jpeg_segment(APP14, b"Adobe\0\x64\0\0\0\0\x01");
        let tables: Vec<u8> = jpeg_segment(0xDB, &[0; 65]);
        let scan: Vec<u8> = jpeg_segment(SOS, &[1, 1, 0, 0, 0x3F, 0]);
        let mut photo: Vec<u8> = vec![MARKER, SOI];
        for part in [
            jfif.clone(),
            jpeg_segment(APP1, &exif(orientation)),
            jpeg_segment(APP1, b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta/>"),
            icc.clone(),
            jpeg_segment(APP2, b"MPF\0preview"),
            jpeg_segment(0xED, b"Photoshop 3.0\0caption"),
            jpeg_segment(COM, b"taken at home"),
            jpeg_segment(APP0, b"JFXX\0\x10thumbnail"),
            jpeg_segment(APP14, b"Ducky\0camera notes"),
            adobe.clone(),
            tables.clone(),
            scan.clone(),
            SCAN.to_vec(),
            vec![MARKER, EOI],
            b"motion photo video".to_vec(),
        ] {
            photo.extend_from_slice(&part);
        }
        let mut expected: Vec<u8> = vec![MARKER, SOI];
        for part in [
            jfif,
            orientation_segment(orientation),
            icc,
            adobe,
            tables,
            scan,
        ] {
            expected.extend_from_slice(&part);
        }
        expected.extend_from_slice(SCAN);
        expected.extend_from_slice(&[MARKER, EOI]);
        (photo, expected)
    }

    #[test]
    fn strip_of_a_jpeg_keeps_the_image_profile_and_orientation_only() {
        let (photo, expected): (Vec<u8>, Vec<u8>) = jpeg_parts(6);
        assert_eq!(strip(&photo), Some(expected));
    }

    #[test]
    fn orientation_reads_back_from_the_segment_it_writes() {
        let segment: Vec<u8> = orientation_segment(8);
        assert_eq!(orientation(&segment[4..]), Some(8));
    }

    #[test]
    fn strip_of_a_jpeg_with_an_unreadable_exif_drops_it_whole() {
        let mut photo: Vec<u8> = vec![MARKER, SOI];
        photo.extend_from_slice(&jpeg_segment(APP1, b"Exif\0\0XX garbage"));
        photo.extend_from_slice(&[MARKER, EOI]);
        assert_eq!(strip(&photo), Some(vec![MARKER, SOI, MARKER, EOI]));
    }

    #[test]
    fn strip_of_a_damaged_jpeg_is_none() {
        let (photo, _): (Vec<u8>, Vec<u8>) = jpeg_parts(1);
        let scan_start: usize = photo.len() - SCAN.len() - 2 - b"motion photo video".len();
        let cases: [&[u8]; 5] = [
            &photo[..scan_start + 3],
            &photo[..30],
            &[MARKER, SOI, 0x00, 0x01],
            &[MARKER, SOI, MARKER, APP1, 0, 1],
            &[MARKER, SOI],
        ];
        let results: Vec<Option<Vec<u8>>> = cases.iter().map(|case| strip(case)).collect();
        assert_eq!(results, vec![None; 5]);
    }

    fn png_chunk(kind: [u8; 4], data: &[u8]) -> Vec<u8> {
        let length: u32 = u32::try_from(data.len()).unwrap_or(u32::MAX);
        let mut chunk: Vec<u8> = length.to_be_bytes().to_vec();
        chunk.extend_from_slice(&kind);
        chunk.extend_from_slice(data);
        chunk.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD]);
        chunk
    }

    fn png_parts() -> (Vec<u8>, Vec<u8>) {
        let header: Vec<u8> = png_chunk(*b"IHDR", &[0; 13]);
        let image: Vec<u8> = png_chunk(*b"IDAT", b"pixels");
        let end: Vec<u8> = png_chunk(*b"IEND", b"");
        let mut photo: Vec<u8> = PNG_SIGNATURE.to_vec();
        for part in [
            header.clone(),
            png_chunk(*b"tEXt", b"Author\0me"),
            png_chunk(*b"eXIf", &exif(1)[6..]),
            png_chunk(*b"iTXt", b"XML:com.adobe.xmp\0\0\0\0\0<x/>"),
            png_chunk(*b"zTXt", b"Comment\0\0zz"),
            png_chunk(*b"tIME", &[7, 234, 12, 20, 10, 0, 0]),
            png_chunk(*b"caBX", b"content credentials"),
            png_chunk(*b"zxIf", b"compressed exif"),
            png_chunk(*b"prVt", b"private"),
            image.clone(),
            end.clone(),
            b"trailing".to_vec(),
        ] {
            photo.extend_from_slice(&part);
        }
        let expected: Vec<u8> = [PNG_SIGNATURE.to_vec(), header, image, end].concat();
        (photo, expected)
    }

    #[test]
    fn strip_of_a_png_drops_text_exif_and_time_chunks() {
        let (photo, expected): (Vec<u8>, Vec<u8>) = png_parts();
        assert_eq!(strip(&photo), Some(expected));
    }

    #[test]
    fn strip_of_a_truncated_png_is_none() {
        let (photo, _): (Vec<u8>, Vec<u8>) = png_parts();
        let cut: usize = photo.len() - b"trailing".len() - 1;
        assert_eq!((strip(&photo[..cut]), strip(&photo[..10])), (None, None));
    }

    fn webp_chunk(kind: [u8; 4], data: &[u8]) -> Vec<u8> {
        let size: u32 = u32::try_from(data.len()).unwrap_or(u32::MAX);
        let mut chunk: Vec<u8> = kind.to_vec();
        chunk.extend_from_slice(&size.to_le_bytes());
        chunk.extend_from_slice(data);
        if data.len() % 2 == 1 {
            chunk.push(0);
        }
        chunk
    }

    fn webp(chunks: &[Vec<u8>]) -> Vec<u8> {
        let body: Vec<u8> = chunks.concat();
        let size: u32 = u32::try_from(body.len() + 4).unwrap_or(u32::MAX);
        [
            b"RIFF".to_vec(),
            size.to_le_bytes().to_vec(),
            b"WEBP".to_vec(),
            body,
        ]
        .concat()
    }

    #[test]
    fn strip_of_a_webp_drops_exif_and_xmp_and_fixes_the_flags_and_size() {
        let profile: Vec<u8> = webp_chunk(*b"ICCP", b"profile");
        let image: Vec<u8> = webp_chunk(*b"VP8 ", b"frame");
        let photo: Vec<u8> = webp(&[
            webp_chunk(*b"VP8X", &[0x20 | 0x0C, 0, 0, 0, 1, 0, 0, 1, 0, 0]),
            profile.clone(),
            image.clone(),
            webp_chunk(*b"EXIF", &exif(3)[6..]),
            webp_chunk(*b"XMP ", b"<x:xmpmeta/>"),
            webp_chunk(*b"XYZW", b"unknown"),
        ]);
        let expected: Vec<u8> = webp(&[
            webp_chunk(*b"VP8X", &[0x20, 0, 0, 0, 1, 0, 0, 1, 0, 0]),
            profile,
            image,
        ]);
        assert_eq!(strip(&photo), Some(expected));
    }

    #[test]
    fn strip_of_a_truncated_webp_is_none() {
        let photo: Vec<u8> = webp(&[webp_chunk(*b"VP8 ", b"frame"), webp_chunk(*b"EXIF", b"gps")]);
        assert_eq!(strip(&photo[..photo.len() - 2]), None);
    }

    #[test]
    fn strip_of_a_webp_with_no_image_is_none() {
        let exif_only: Vec<u8> = webp(&[webp_chunk(*b"EXIF", b"gps")]);
        let mut short_riff: Vec<u8> = webp(&[webp_chunk(*b"VP8 ", b"frame")]);
        short_riff[4..8].copy_from_slice(&3_u32.to_le_bytes());
        let cases: [Vec<u8>; 3] = [webp(&[]), short_riff, exif_only];
        let results: Vec<Option<Vec<u8>>> = cases.iter().map(|case| strip(case)).collect();
        assert_eq!(results, vec![None; 3]);
    }

    #[test]
    fn strip_of_a_file_that_is_no_photo_is_none() {
        assert_eq!(strip(b"GIF89a not handled"), None);
    }

    /// A JPEG, a PNG and a WebP with metadata, as a crafted import starts from.
    fn sample_photos() -> [Vec<u8>; 3] {
        [
            jpeg_parts(6).0,
            png_parts().0,
            webp(&[
                webp_chunk(*b"VP8X", &[0x0C, 0, 0, 0, 1, 0, 0, 1, 0, 0]),
                webp_chunk(*b"VP8 ", b"frame"),
                webp_chunk(*b"EXIF", &exif(3)[6..]),
            ]),
        ]
    }

    proptest::proptest! {
        /// An export of a crafted photo cleans it: lengths and offsets set to anything must give
        /// a result or None, never a panic or an overflow.
        #[test]
        fn strip_of_a_photo_with_any_byte_changed_and_cut_anywhere_never_panics(
            kind in 0..3_usize,
            at in 0..1_usize << 16,
            value: u8,
            cut in 0..1_usize << 16,
        ) {
            let mut photo: Vec<u8> = sample_photos()[kind].clone();
            let at: usize = at % photo.len();
            photo[at] = value;
            photo.truncate(cut % (photo.len() + 1));
            let cleaned: Option<Vec<u8>> = strip(&photo);
            proptest::prop_assert!(cleaned.is_none_or(|cleaned| cleaned.len() <= photo.len() + 64));
        }
    }
}
