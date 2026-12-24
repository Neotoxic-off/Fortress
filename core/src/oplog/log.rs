//! A device's log file, `log/<device id>.log`: `FTL1`, then its frames, each chained to the one
//! before. Reading checks the whole chain; a frame cut short at the very end, as a crash during
//! an append leaves it, is reported so the device can cut it away and write on.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use super::{DeviceId, Frame, FrameError, Hlc, Position, VaultId, open_frame};
use crate::crypto::MasterKey;

const MAGIC: &[u8; 4] = b"FTL1";
/// Largest log read whole; a longer one waits for compaction rather than filling memory.
pub const MAX_LOG_BYTES: u64 = 1 << 30;
const GENESIS_PREV: [u8; 32] = [0; 32];
/// Stamps rise with every change of a log: a device stamps after all it made before.
const NOT_LATER: &str = "stamped no later than the change before it";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Log {
    pub frames: Vec<Frame>,
    /// Bytes of whole frames, magic included: where the next frame goes.
    pub end: u64,
    /// True when bytes past `end` hold a frame cut short, or frames of a batch left unfinished.
    pub torn: bool,
    /// Where the log stops being sound; `frames` holds what came before.
    pub damaged: Option<Damage>,
}

/// The frame numbered `seq` is damaged, missing or out of place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Damage {
    pub seq: u64,
    pub reason: &'static str,
}

impl std::fmt::Display for Damage {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "log frame {} is {}", self.seq, self.reason)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum LogError {
    /// The file does not start as a log does.
    NotALog,
    /// The file is longer than any log this build reads.
    TooLarge,
    /// A newer Fortress wrote the frame numbered `seq`.
    Newer { seq: u64 },
    /// The file could not be read.
    Unreadable(io::ErrorKind),
}

impl std::fmt::Display for LogError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotALog => formatter.write_str("the file is not a Fortress log"),
            Self::TooLarge => formatter.write_str("the log is too large to read"),
            Self::Newer { seq } => write!(formatter, "a newer Fortress wrote log frame {seq}"),
            Self::Unreadable(kind) => write!(formatter, "the log could not be read: {kind}"),
        }
    }
}

impl std::error::Error for LogError {}

impl Log {
    const EMPTY: Self = Self {
        frames: Vec::new(),
        end: MAGIC.len() as u64,
        torn: false,
        damaged: None,
    };

    /// Where this device's next frame goes, sealed under key epoch `epoch`.
    #[must_use]
    pub fn next(&self, epoch: u32) -> Position {
        self.frames.last().map_or(
            Position {
                epoch,
                seq: 1,
                prev: GENESIS_PREV,
            },
            |last| Position {
                epoch,
                seq: last.position.seq + 1,
                prev: last.hash,
            },
        )
    }
}

/// Reads the log `bytes` of `device` in `vault`: every frame must open, follow the one before
/// in number and hash, keep or raise its key epoch and stamp each change later than the one
/// before. The first that does not marks the log damaged; the frames before it are kept.
pub fn read_log(
    vault: &VaultId,
    device: &DeviceId,
    key: &MasterKey,
    bytes: &[u8],
) -> Result<Log, LogError> {
    let body: &[u8] = bytes.strip_prefix(MAGIC).ok_or(LogError::NotALog)?;
    let mut log: Log = Log::EMPTY;
    let mut rest: &[u8] = body;
    while !rest.is_empty() {
        let expected: Position = log.next(log.frames.last().map_or(0, |last| last.position.epoch));
        let opened: Result<Frame, Damage> = match open_frame(vault, device, key, rest) {
            Err(FrameError::Torn) => {
                log.torn = true;
                break;
            }
            Err(FrameError::Newer) => return Err(LogError::Newer { seq: expected.seq }),
            Err(_) => Err(damaged(&expected, "damaged")),
            Ok(frame) => check_place(&frame.position, &expected)
                .and_then(|()| check_stamps(&frame, last_stamp(&log), &expected))
                .map(|()| frame),
        };
        let frame: Frame = match opened {
            Ok(frame) => frame,
            Err(damage) => {
                log.damaged = Some(damage);
                break;
            }
        };
        rest = &rest[frame.length..];
        log.end += frame.length as u64;
        log.frames.push(frame);
    }
    drop_unfinished_batch(&mut log);
    Ok(log)
}

/// Frames of a batch whose closing frame never landed are no part of the log: like a frame
/// cut short, they lie past `end`, and the next append cuts them.
fn drop_unfinished_batch(log: &mut Log) {
    while let Some(frame) = log.frames.pop_if(|frame| frame.continues) {
        log.end -= frame.length as u64;
        log.torn = true;
    }
}

/// The stamp of the last change of `log`, `None` before the first.
fn last_stamp(log: &Log) -> Option<Hlc> {
    log.frames
        .iter()
        .rev()
        .find_map(|frame| frame.changes.last())
        .map(|change| change.hlc)
}

/// Every change of `frame` must be stamped later than the one before it, from `after` on.
fn check_stamps(frame: &Frame, after: Option<Hlc>, expected: &Position) -> Result<(), Damage> {
    let mut previous: Option<Hlc> = after;
    for change in &frame.changes {
        if previous.is_some_and(|before| change.hlc <= before) {
            return Err(damaged(expected, NOT_LATER));
        }
        previous = Some(change.hlc);
    }
    Ok(())
}

fn check_place(found: &Position, expected: &Position) -> Result<(), Damage> {
    if found.seq != expected.seq {
        return Err(damaged(expected, "missing"));
    }
    if found.prev != expected.prev {
        return Err(damaged(expected, "not chained to the frame before it"));
    }
    if found.epoch < expected.epoch {
        return Err(damaged(expected, "sealed with an older key"));
    }
    Ok(())
}

const fn damaged(expected: &Position, reason: &'static str) -> Damage {
    Damage {
        seq: expected.seq,
        reason,
    }
}

/// Reads the log file at `path`; an absent file is an empty log.
pub fn read_log_file(
    vault: &VaultId,
    device: &DeviceId,
    key: &MasterKey,
    path: &Path,
) -> Result<Log, LogError> {
    read_log(vault, device, key, &read_log_bytes(path)?)
}

/// The bytes of a log that holds no frame yet.
#[must_use]
pub fn empty_log_bytes() -> Vec<u8> {
    MAGIC.to_vec()
}

/// The bytes of the log file at `path`; an absent file, or one a crash left before its magic was
/// whole, gives those of an empty log.
pub fn read_log_bytes(path: &Path) -> Result<Vec<u8>, LogError> {
    let file: File = match File::open(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(empty_log_bytes()),
        other => other?,
    };
    if file.metadata()?.len() > MAX_LOG_BYTES {
        return Err(LogError::TooLarge);
    }
    let mut bytes: Vec<u8> = Vec::new();
    io::Read::read_to_end(&mut io::Read::take(file, MAX_LOG_BYTES + 1), &mut bytes)?;
    if bytes.len() < MAGIC.len() && MAGIC.starts_with(&bytes) {
        return Ok(empty_log_bytes());
    }
    Ok(bytes)
}

impl From<io::Error> for LogError {
    fn from(error: io::Error) -> Self {
        Self::Unreadable(error.kind())
    }
}

/// Appends `frame` at `end`, the end of the log's whole frames, and flushes it to disk; a new
/// log starts with its magic. Whatever lay past `end`, a frame cut short, is cut away first.
pub fn append_frame(path: &Path, end: u64, frame: &[u8]) -> io::Result<()> {
    let mut file: File = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    if file.metadata()?.len() < MAGIC.len() as u64 {
        file.set_len(0)?;
        file.write_all(MAGIC)?;
    } else {
        file.set_len(end)?;
    }
    io::Seek::seek(&mut file, io::SeekFrom::End(0))?;
    file.write_all(frame)?;
    file.sync_data()
}

/// The folder of the vault at `root` that holds every device's log.
#[must_use]
pub fn log_folder(root: &Path) -> std::path::PathBuf {
    root.join("log")
}

/// The log of `device` in the vault at `root`.
#[must_use]
pub fn log_path(root: &Path, device: &DeviceId) -> std::path::PathBuf {
    log_folder(root).join(format!("{}.log", device.as_str()))
}

/// Creates the log folder of the vault at `root` if it is missing.
pub fn create_log_folder(root: &Path) -> io::Result<()> {
    fs::create_dir_all(log_folder(root))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ed25519_dalek::SigningKey;

    use super::*;
    use crate::crypto::random_bytes;
    use crate::oplog::{Batch, Change, Hlc, Op, seal_frame};
    use crate::testing::{ScratchDir, TestResult};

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

        fn seal(&self, position: &Position) -> Result<Vec<u8>, FrameError> {
            self.seal_marked(position, false)
        }

        /// A frame at `position`, marked as going on in the next frame when `continues`.
        fn seal_marked(&self, position: &Position, continues: bool) -> Result<Vec<u8>, FrameError> {
            self.seal_stamped(position, continues, position.seq)
        }

        /// A frame at `position` whose one change is stamped at `millis`.
        fn seal_stamped(
            &self,
            position: &Position,
            continues: bool,
            millis: u64,
        ) -> Result<Vec<u8>, FrameError> {
            let change: Change = Change {
                hlc: Hlc { millis, counter: 0 },
                op: Op::Purge { ids: Vec::new() },
            };
            let batch: Batch<'_> = Batch {
                changes: &[change],
                continues,
            };
            seal_frame(&self.vault, &self.key, &self.signer, position, &batch)
        }

        fn read(&self, bytes: &[u8]) -> Result<Log, LogError> {
            read_log(&self.vault, &self.device(), &self.key, bytes)
        }

        /// A log of `count` frames, each in its right place.
        fn log(&self, count: u64) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
            let mut bytes: Vec<u8> = MAGIC.to_vec();
            for _ in 0..count {
                let position: Position = self.read(&bytes)?.next(0);
                bytes.extend(self.seal(&position)?);
            }
            Ok(bytes)
        }
    }

    #[test]
    fn read_log_gives_every_frame_in_order_and_the_next_place() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let bytes: Vec<u8> = fixture.log(3)?;
        let log: Log = fixture.read(&bytes)?;
        let seqs: Vec<u64> = log.frames.iter().map(|frame| frame.position.seq).collect();
        assert_eq!(seqs, [1, 2, 3]);
        assert_eq!(log.end, bytes.len() as u64);
        assert!(!log.torn);
        let next: Position = log.next(0);
        assert_eq!((next.seq, next.prev), (4, log.frames[2].hash));
        Ok(())
    }

    #[test]
    fn read_log_of_an_empty_log_starts_at_frame_1() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let log: Log = fixture.read(MAGIC)?;
        assert_eq!(
            log.next(2),
            Position {
                epoch: 2,
                seq: 1,
                prev: GENESIS_PREV
            }
        );
        Ok(())
    }

    #[test]
    fn read_log_marks_damaged_a_frame_stamped_no_later_than_the_change_before_it() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let sound: Vec<u8> = fixture.log(2)?;
        let next: Position = fixture.read(&sound)?.next(0);
        let bytes: Vec<u8> = [sound.as_slice(), &fixture.seal_stamped(&next, false, 2)?].concat();
        let log: Log = fixture.read(&bytes)?;
        assert_eq!(log.frames.len(), 2);
        assert_eq!(
            log.damaged,
            Some(Damage {
                seq: 3,
                reason: NOT_LATER
            })
        );
        Ok(())
    }

    #[test]
    fn read_log_leaves_out_a_batch_whose_closing_frame_never_landed() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let closed: Vec<u8> = fixture.log(1)?;
        let first: Position = fixture.read(&closed)?.next(0);
        let opening: Vec<u8> = fixture.seal_marked(&first, true)?;
        let with_opening: Vec<u8> = [closed.as_slice(), &opening].concat();
        let second: Position = Position {
            epoch: 0,
            seq: 3,
            prev: *blake3::hash(&opening).as_bytes(),
        };
        let unfinished: Vec<u8> = [
            with_opening.as_slice(),
            &fixture.seal_marked(&second, true)?,
        ]
        .concat();
        let finished: Vec<u8> = [
            with_opening.as_slice(),
            &fixture.seal_marked(&second, false)?,
        ]
        .concat();
        let log: Log = fixture.read(&unfinished)?;
        assert_eq!(
            (log.frames.len(), log.end, log.torn),
            (1, closed.len() as u64, true)
        );
        assert_eq!(fixture.read(&finished)?.frames.len(), 3);
        Ok(())
    }

    #[test]
    fn read_log_reports_a_last_frame_cut_short_and_keeps_the_others() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let whole: Vec<u8> = fixture.log(2)?;
        let one: Vec<u8> = fixture.log(1)?;
        let log: Log = fixture.read(&whole[..whole.len() - 10])?;
        assert_eq!(
            (log.frames.len(), log.end, log.torn),
            (1, one.len() as u64, true)
        );
        Ok(())
    }

    /// How many frames reading `bytes` keeps, and where it found damage.
    fn kept(fixture: &Fixture, bytes: &[u8]) -> Result<(usize, Option<Damage>), LogError> {
        fixture
            .read(bytes)
            .map(|log| (log.frames.len(), log.damaged))
    }

    #[test]
    fn read_log_stops_at_a_missing_a_repeated_or_an_unchained_frame_and_keeps_those_before()
    -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let first: Vec<u8> = fixture.seal(&Position {
            epoch: 0,
            seq: 1,
            prev: GENESIS_PREV,
        })?;
        let skipped: Vec<u8> = fixture.seal(&Position {
            epoch: 0,
            seq: 2,
            prev: [7; 32],
        })?;
        let gap: Vec<u8> = [
            MAGIC.as_slice(),
            &fixture.seal(&Position {
                epoch: 0,
                seq: 2,
                prev: GENESIS_PREV,
            })?,
        ]
        .concat();
        let repeated: Vec<u8> = [MAGIC.as_slice(), &first, &first].concat();
        let unchained: Vec<u8> = [MAGIC.as_slice(), &first, &skipped].concat();
        let results: [Result<(usize, Option<Damage>), LogError>; 3] =
            [gap, repeated, unchained].map(|bytes| kept(&fixture, &bytes));
        assert_eq!(
            results,
            [
                Ok((
                    0,
                    Some(Damage {
                        seq: 1,
                        reason: "missing"
                    })
                )),
                Ok((
                    1,
                    Some(Damage {
                        seq: 2,
                        reason: "missing"
                    })
                )),
                Ok((
                    1,
                    Some(Damage {
                        seq: 2,
                        reason: "not chained to the frame before it"
                    })
                )),
            ]
        );
        Ok(())
    }

    #[test]
    fn read_log_stops_at_a_frame_sealed_with_an_older_key_epoch() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let first: Vec<u8> = fixture.seal(&Position {
            epoch: 1,
            seq: 1,
            prev: GENESIS_PREV,
        })?;
        let hash: [u8; 32] = fixture.read(&[MAGIC.as_slice(), &first].concat())?.frames[0].hash;
        let older: Vec<u8> = fixture.seal(&Position {
            epoch: 0,
            seq: 2,
            prev: hash,
        })?;
        assert_eq!(
            kept(&fixture, &[MAGIC.as_slice(), &first, &older].concat()),
            Ok((
                1,
                Some(Damage {
                    seq: 2,
                    reason: "sealed with an older key"
                })
            ))
        );
        Ok(())
    }

    #[test]
    fn read_log_keeps_the_frames_before_a_damaged_one_and_refuses_a_file_that_is_no_log()
    -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let first: Vec<u8> = fixture.log(1)?;
        let mut bytes: Vec<u8> = fixture.log(3)?;
        bytes[first.len() + 20] ^= 1;
        let log: Log = fixture.read(&bytes)?;
        assert_eq!(
            (log.frames.len(), log.end, log.damaged),
            (
                1,
                first.len() as u64,
                Some(Damage {
                    seq: 2,
                    reason: "damaged"
                })
            )
        );
        assert_eq!(fixture.read(b"FTB1"), Err(LogError::NotALog));
        Ok(())
    }

    #[test]
    fn append_frame_starts_a_log_then_adds_to_it_and_cuts_a_torn_tail() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let scratch: ScratchDir = ScratchDir::new()?;
        let path: PathBuf = scratch.0.join("device.log");
        let first: Vec<u8> = fixture.seal(&Position {
            epoch: 0,
            seq: 1,
            prev: GENESIS_PREV,
        })?;
        append_frame(&path, MAGIC.len() as u64, &first)?;
        let log: Log = read_log_file(&fixture.vault, &fixture.device(), &fixture.key, &path)?;
        let second: Vec<u8> = fixture.seal(&log.next(0))?;
        let mut file: File = OpenOptions::new().append(true).open(&path)?;
        file.write_all(&second[..10])?;
        drop(file);
        let torn: Log = read_log_file(&fixture.vault, &fixture.device(), &fixture.key, &path)?;
        assert!(torn.torn);
        append_frame(&path, torn.end, &second)?;
        let read: Log = read_log_file(&fixture.vault, &fixture.device(), &fixture.key, &path)?;
        assert_eq!((read.frames.len(), read.torn), (2, false));
        Ok(())
    }

    #[test]
    fn read_log_file_of_a_missing_file_is_an_empty_log() -> TestResult {
        let fixture: Fixture = Fixture::new()?;
        let scratch: ScratchDir = ScratchDir::new()?;
        let log: Log = read_log_file(
            &fixture.vault,
            &fixture.device(),
            &fixture.key,
            &scratch.0.join("none.log"),
        )?;
        assert_eq!((log.frames.len(), log.end), (0, MAGIC.len() as u64));
        Ok(())
    }
}
