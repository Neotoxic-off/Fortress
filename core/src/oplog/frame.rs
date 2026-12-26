//! One frame of a device's log: a batch of changes sealed with the vault's log key, then signed
//! by the device. On disk a frame is
//!
//! `length u32 | version u8 | epoch u32 | seq u64 | prev [32] | nonce [24] | sealed | signature [64]`
//!
//! with integers little-endian and `length` counting every byte after itself. The seal binds the
//! vault, the device and the position, so a frame cannot be moved to another log or place; the
//! signature covers the same and the sealed bytes, so only the device's key could have made it.
//! `prev` is the hash of the device's previous frame, which chains each log.

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use zeroize::Zeroizing;

use serde::{Deserialize, Serialize};

use super::{Change, DeviceId, VaultId};
use crate::crypto::{MasterKey, random_bytes};

const VERSION: u8 = 1;
/// Keeps these signatures apart from anything else the device key signs.
const DOMAIN: &[u8] = b"fortress/log-frame/v1";
const KEY_CONTEXT: &str = "fortress log frame v1";
const LENGTH_BYTES: usize = 4;
/// Version, epoch, seq and prev: the part of the header the seal authenticates.
const POSITION_BYTES: usize = 1 + 4 + 8 + 32;
const NONCE_BYTES: usize = 24;
const HEADER_BYTES: usize = POSITION_BYTES + NONCE_BYTES;
const TAG_BYTES: usize = 16;
const SIGNATURE_BYTES: usize = 64;
/// Bodies are padded to a multiple of this, so a frame's size says little about its changes.
const PADDING_BUCKET: usize = 256;
/// Largest padded body: a bigger batch of changes is split over several frames.
const MAX_BODY_BYTES: usize = 1 << 20;
const MAX_FRAME_BYTES: usize = HEADER_BYTES + MAX_BODY_BYTES + TAG_BYTES + SIGNATURE_BYTES;
const MIN_FRAME_BYTES: usize = HEADER_BYTES + TAG_BYTES + SIGNATURE_BYTES;

/// Where a frame sits in its device's log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    /// Which vault key sealed it; one more at each re-key.
    pub epoch: u32,
    /// 1 for a device's first frame, then one more for each.
    pub seq: u64,
    /// Hash of the device's previous frame; zeros for its first.
    pub prev: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub position: Position,
    pub changes: Vec<Change>,
    /// True when the batch these changes belong to goes on in the next frame.
    pub continues: bool,
    /// What the next frame of the log names as `prev`.
    pub hash: [u8; 32],
    /// Bytes the frame takes on disk.
    pub length: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum FrameError {
    /// The bytes end before the frame does, as a write cut short by a crash leaves them.
    Torn,
    /// The frame was changed, made for another vault or device, or sealed with another key.
    Damaged(&'static str),
    /// A newer Fortress wrote the frame; this build cannot read it.
    Newer,
    /// The changes do not fit in one frame.
    TooLarge,
    /// The system random generator failed.
    NoRandom,
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Torn => formatter.write_str("the log ends inside a frame"),
            Self::Damaged(reason) => write!(formatter, "a log frame is damaged: {reason}"),
            Self::Newer => formatter.write_str("a newer Fortress wrote this log"),
            Self::TooLarge => formatter.write_str("the changes do not fit in one log frame"),
            Self::NoRandom => formatter.write_str("the system random generator failed"),
        }
    }
}

impl std::error::Error for FrameError {}

/// What a frame's sealed body holds: some changes of one batch, and whether the batch goes on
/// in the next frame. A reader drops a batch whose closing frame never landed.
#[derive(Serialize)]
pub struct Batch<'a> {
    pub changes: &'a [Change],
    pub continues: bool,
}

#[derive(Deserialize)]
struct StoredBatch {
    changes: Vec<Change>,
    continues: bool,
}

/// The frame holding `batch` at `position` in the log of the device that `signer` is.
pub fn seal_frame(
    vault: &VaultId,
    key: &MasterKey,
    signer: &SigningKey,
    position: &Position,
    batch: &Batch<'_>,
) -> Result<Vec<u8>, FrameError> {
    let json: Vec<u8> = serde_json::to_vec(batch).map_err(|_| FrameError::TooLarge)?;
    seal_body(VERSION, vault, key, signer, position, &padded(&json)?)
}

fn seal_body(
    version: u8,
    vault: &VaultId,
    key: &MasterKey,
    signer: &SigningKey,
    position: &Position,
    body: &[u8],
) -> Result<Vec<u8>, FrameError> {
    let device: DeviceId = DeviceId::of(&signer.verifying_key());
    let nonce: [u8; NONCE_BYTES] = random_bytes().map_err(|_| FrameError::NoRandom)?;
    let mut header: Vec<u8> = position_bytes(version, position);
    let sealed: Vec<u8> = key
        .derive(KEY_CONTEXT)
        .seal(&nonce, &bound(vault, &device, &header), body)
        .map_err(|_| FrameError::TooLarge)?;
    header.extend_from_slice(&nonce);
    let signature: Signature = signer.sign(&signed(vault, &device, &header, &sealed));
    let length: u32 = u32::try_from(header.len() + sealed.len() + SIGNATURE_BYTES)
        .map_err(|_| FrameError::TooLarge)?;
    let mut frame: Vec<u8> = length.to_le_bytes().to_vec();
    frame.extend_from_slice(&header);
    frame.extend_from_slice(&sealed);
    frame.extend_from_slice(&signature.to_bytes());
    Ok(frame)
}

/// Reads the frame at the start of `bytes`, which may hold more after it, as the log of
/// `device` in `vault`. Nothing is allocated for a length past `MAX_BODY_BYTES`.
pub fn open_frame(
    vault: &VaultId,
    device: &DeviceId,
    key: &MasterKey,
    bytes: &[u8],
) -> Result<Frame, FrameError> {
    let length_bytes: [u8; LENGTH_BYTES] = bytes
        .get(..LENGTH_BYTES)
        .and_then(|slice| slice.try_into().ok())
        .ok_or(FrameError::Torn)?;
    let length: usize = usize::try_from(u32::from_le_bytes(length_bytes))
        .map_err(|_| FrameError::Damaged("length"))?;
    if !(MIN_FRAME_BYTES..=MAX_FRAME_BYTES).contains(&length) {
        return Err(FrameError::Damaged("length"));
    }
    let whole: &[u8] = bytes.get(..LENGTH_BYTES + length).ok_or(FrameError::Torn)?;
    let (header, rest): (&[u8], &[u8]) = whole[LENGTH_BYTES..].split_at(HEADER_BYTES);
    let (sealed, signature): (&[u8], &[u8]) = rest.split_at(rest.len() - SIGNATURE_BYTES);
    let verifying: VerifyingKey = device
        .verifying_key()
        .ok_or(FrameError::Damaged("device id"))?;
    let signature: Signature =
        Signature::from_slice(signature).map_err(|_| FrameError::Damaged("signature"))?;
    verifying
        .verify_strict(&signed(vault, device, header, sealed), &signature)
        .map_err(|_| FrameError::Damaged("signature"))?;
    let (position_part, nonce): (&[u8], &[u8]) = header.split_at(POSITION_BYTES);
    if position_part[0] != VERSION {
        return Err(if position_part[0] > VERSION {
            FrameError::Newer
        } else {
            FrameError::Damaged("version")
        });
    }
    let nonce: [u8; NONCE_BYTES] = nonce.try_into().map_err(|_| FrameError::Damaged("nonce"))?;
    let aad: Vec<u8> = bound(vault, device, position_part);
    let body: Zeroizing<Vec<u8>> = key
        .open_derived(KEY_CONTEXT, &nonce, &aad, sealed)
        .map_err(|_| FrameError::Damaged("seal"))?;
    let batch: StoredBatch = read_batch(&body)?;
    Ok(Frame {
        position: read_position(position_part)?,
        changes: batch.changes,
        continues: batch.continues,
        hash: *blake3::hash(whole).as_bytes(),
        length: whole.len(),
    })
}

fn position_bytes(version: u8, position: &Position) -> Vec<u8> {
    let mut bytes: Vec<u8> = Vec::with_capacity(HEADER_BYTES);
    bytes.push(version);
    bytes.extend_from_slice(&position.epoch.to_le_bytes());
    bytes.extend_from_slice(&position.seq.to_le_bytes());
    bytes.extend_from_slice(&position.prev);
    bytes
}

fn read_position(bytes: &[u8]) -> Result<Position, FrameError> {
    let damaged = |_| FrameError::Damaged("position");
    Ok(Position {
        epoch: u32::from_le_bytes(bytes[1..5].try_into().map_err(damaged)?),
        seq: u64::from_le_bytes(bytes[5..13].try_into().map_err(damaged)?),
        prev: bytes[13..POSITION_BYTES].try_into().map_err(damaged)?,
    })
}

/// What the seal authenticates beside the body.
fn bound(vault: &VaultId, device: &DeviceId, position: &[u8]) -> Vec<u8> {
    let mut bytes: Vec<u8> = DOMAIN.to_vec();
    bytes.extend_from_slice(vault.as_bytes());
    bytes.extend_from_slice(device.as_str().as_bytes());
    bytes.extend_from_slice(position);
    bytes
}

/// What the device signs.
fn signed(vault: &VaultId, device: &DeviceId, header: &[u8], sealed: &[u8]) -> Vec<u8> {
    let mut bytes: Vec<u8> = bound(vault, device, header);
    bytes.extend_from_slice(sealed);
    bytes
}

/// `json` behind its length, then zeros up to the next multiple of `PADDING_BUCKET`.
fn padded(json: &[u8]) -> Result<Vec<u8>, FrameError> {
    let length: u32 = u32::try_from(json.len()).map_err(|_| FrameError::TooLarge)?;
    let size: usize = (LENGTH_BYTES + json.len()).next_multiple_of(PADDING_BUCKET);
    if size > MAX_BODY_BYTES {
        return Err(FrameError::TooLarge);
    }
    let mut body: Vec<u8> = Vec::with_capacity(size);
    body.extend_from_slice(&length.to_le_bytes());
    body.extend_from_slice(json);
    body.resize(size, 0);
    Ok(body)
}

/// Only a holder of the vault key could seal the body, so a body this build cannot parse comes
/// from a newer Fortress; an invalid change, though, is refused as damage.
fn read_batch(body: &[u8]) -> Result<StoredBatch, FrameError> {
    let length_bytes: [u8; LENGTH_BYTES] = body
        .get(..LENGTH_BYTES)
        .and_then(|slice| slice.try_into().ok())
        .ok_or(FrameError::Damaged("padding"))?;
    let length: usize = usize::try_from(u32::from_le_bytes(length_bytes))
        .map_err(|_| FrameError::Damaged("padding"))?;
    let json: &[u8] = body
        .get(LENGTH_BYTES..LENGTH_BYTES + length)
        .ok_or(FrameError::Damaged("padding"))?;
    let batch: StoredBatch = serde_json::from_slice(json).map_err(|_| FrameError::Newer)?;
    if batch.changes.iter().all(|change| change.op.is_valid()) {
        Ok(batch)
    } else {
        Err(FrameError::Damaged("change"))
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::index::NodeId;
    use crate::oplog::{Hlc, MAX_PURGE_IDS, Op};
    use crate::testing::TestResult;

    struct Fixture {
        vault: VaultId,
        key: MasterKey,
        signer: SigningKey,
    }

    impl Fixture {
        fn new() -> Result<Self, Box<dyn std::error::Error>> {
            Ok(Self {
                vault: VaultId::generate()?,
                key: MasterKey::generate()?,
                signer: SigningKey::from_bytes(&random_bytes()?),
            })
        }

        fn device(&self) -> DeviceId {
            DeviceId::of(&self.signer.verifying_key())
        }

        fn seal(&self, changes: &[Change]) -> Result<Vec<u8>, FrameError> {
            let batch: Batch<'_> = Batch {
                changes,
                continues: false,
            };
            seal_frame(&self.vault, &self.key, &self.signer, &POSITION, &batch)
        }

        fn open(&self, bytes: &[u8]) -> Result<Frame, FrameError> {
            open_frame(&self.vault, &self.device(), &self.key, bytes)
        }
    }

    const POSITION: Position = Position {
        epoch: 3,
        seq: 7,
        prev: [9; 32],
    };

    fn rename(name: &str) -> Result<Change, Box<dyn std::error::Error>> {
        Ok(Change {
            hlc: Hlc {
                millis: 5,
                counter: 1,
            },
            op: Op::Rename {
                id: NodeId::try_from("1".repeat(32))?,
                name: name.to_owned(),
            },
        })
    }

    #[test]
    fn open_reads_back_the_sealed_frame_and_ignores_what_follows_it() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let changes: Vec<Change> = vec![rename("a.txt")?, rename("b.txt")?];
        let bytes: Vec<u8> = fixture.seal(&changes)?;
        let mut followed: Vec<u8> = bytes.clone();
        followed.extend_from_slice(b"next frame");
        let frame: Frame = fixture.open(&followed)?;
        assert_eq!(frame.position, POSITION);
        assert_eq!(frame.changes, changes);
        assert_eq!(frame.length, bytes.len());
        assert_eq!(frame.hash, *blake3::hash(&bytes).as_bytes());
        Ok(())
    }

    #[test]
    fn a_frame_says_whether_its_batch_goes_on_in_the_next() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let marks: Vec<bool> = [true, false]
            .into_iter()
            .map(|continues| {
                let batch: Batch<'_> = Batch {
                    changes: &[],
                    continues,
                };
                let bytes: Vec<u8> = seal_frame(
                    &fixture.vault,
                    &fixture.key,
                    &fixture.signer,
                    &POSITION,
                    &batch,
                )?;
                Ok(fixture.open(&bytes)?.continues)
            })
            .collect::<Result<_, FrameError>>()?;
        assert_eq!(marks, [true, false]);
        Ok(())
    }

    #[test]
    fn frames_with_names_of_different_lengths_have_the_same_size() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let short: Vec<u8> = fixture.seal(&[rename("a")?])?;
        let long: Vec<u8> = fixture.seal(&[rename(&"a".repeat(100))?])?;
        assert_eq!(short.len(), long.len());
        Ok(())
    }

    #[test]
    fn a_frame_read_as_another_vault_or_device_or_with_another_key_is_damaged() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let other: Fixture = Fixture::new()?;
        let bytes: Vec<u8> = fixture.seal(&[rename("a.txt")?])?;
        let results: [Result<Frame, FrameError>; 3] = [
            open_frame(&other.vault, &fixture.device(), &fixture.key, &bytes),
            open_frame(&fixture.vault, &other.device(), &fixture.key, &bytes),
            open_frame(&fixture.vault, &fixture.device(), &other.key, &bytes),
        ];
        assert_eq!(
            results.map(Result::err),
            [
                Some(FrameError::Damaged("signature")),
                Some(FrameError::Damaged("signature")),
                Some(FrameError::Damaged("seal")),
            ]
        );
        Ok(())
    }

    #[test]
    fn a_frame_signed_by_a_newer_fortress_is_newer() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let body: Vec<u8> = padded(b"[]")?;
        let bytes: Vec<u8> = seal_body(
            VERSION + 1,
            &fixture.vault,
            &fixture.key,
            &fixture.signer,
            &POSITION,
            &body,
        )?;
        assert_eq!(fixture.open(&bytes), Err(FrameError::Newer));
        Ok(())
    }

    #[test]
    fn a_body_with_an_unknown_change_is_newer() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let body: Vec<u8> =
            padded(br#"{"changes":[{"hlc":{"millis":1,"counter":0},"op":{"op":"tag","id":"x"}}],"continues":false}"#)?;
        let bytes: Vec<u8> = seal_body(
            VERSION,
            &fixture.vault,
            &fixture.key,
            &fixture.signer,
            &POSITION,
            &body,
        )?;
        assert_eq!(fixture.open(&bytes), Err(FrameError::Newer));
        Ok(())
    }

    #[test]
    fn a_change_with_an_invalid_name_is_damaged() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let bytes: Vec<u8> = fixture.seal(&[rename("../escape")?])?;
        assert_eq!(fixture.open(&bytes), Err(FrameError::Damaged("change")));
        Ok(())
    }

    #[test]
    fn a_purge_of_too_many_items_is_damaged() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let id: NodeId = NodeId::try_from("2".repeat(32))?;
        let purge: Change = Change {
            hlc: Hlc::default(),
            op: Op::Purge {
                ids: vec![id; MAX_PURGE_IDS + 1],
            },
        };
        let bytes: Vec<u8> = fixture.seal(&[purge])?;
        assert_eq!(fixture.open(&bytes), Err(FrameError::Damaged("change")));
        Ok(())
    }

    #[test]
    fn changes_past_the_body_limit_are_too_large() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let changes: Vec<Change> = vec![rename(&"a".repeat(200))?; MAX_BODY_BYTES / 200];
        assert_eq!(fixture.seal(&changes), Err(FrameError::TooLarge));
        Ok(())
    }

    #[test]
    fn a_length_outside_the_frame_limits_is_damaged_before_any_read() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let too_long: [u8; 4] = u32::try_from(MAX_FRAME_BYTES + 1)?.to_le_bytes();
        let too_short: [u8; 4] = u32::try_from(MIN_FRAME_BYTES - 1)?.to_le_bytes();
        assert_eq!(fixture.open(&too_long), Err(FrameError::Damaged("length")));
        assert_eq!(fixture.open(&too_short), Err(FrameError::Damaged("length")));
        Ok(())
    }

    proptest! {
        #[test]
        fn a_frame_cut_anywhere_is_torn(cut in 0..1_usize << 16) {
            let fixture: Fixture = Fixture::new().map_err(|error| TestCaseError::fail(error.to_string()))?;
            let bytes: Vec<u8> = fixture.seal(&[]).map_err(|error| TestCaseError::fail(error.to_string()))?;
            let cut: usize = cut % bytes.len();
            prop_assert_eq!(fixture.open(&bytes[..cut]), Err(FrameError::Torn));
        }

        #[test]
        fn a_frame_with_any_byte_changed_after_its_length_is_damaged(at in 0..1_usize << 16, flip in 1..=255_u8) {
            let fixture: Fixture = Fixture::new().map_err(|error| TestCaseError::fail(error.to_string()))?;
            let mut bytes: Vec<u8> = fixture.seal(&[]).map_err(|error| TestCaseError::fail(error.to_string()))?;
            let at: usize = LENGTH_BYTES + at % (bytes.len() - LENGTH_BYTES);
            bytes[at] ^= flip;
            prop_assert!(matches!(fixture.open(&bytes), Err(FrameError::Damaged(_))));
        }
    }
}
