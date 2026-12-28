//! The change log of vault format 2. Each device appends what it changes to its own log; the
//! index is what `merge` rebuilds from every log, the same on each device whatever order the
//! entries arrived in. An entry states the value a field took, not the action that set it.

mod activity;
mod device;
mod diff;
mod frame;
mod hlc;
mod log;
mod members;
mod merge;
mod roster;

use std::collections::BTreeSet;
use std::fmt;

use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};

pub use activity::{Action, Event, Subject, activity};
pub use device::{Device, Devices, Head, SecretProtector};
pub use diff::{ImmutableChange, diff};
pub use frame::{Batch, Frame, FrameError, Position, open_frame, seal_frame};

pub use hlc::{ClockError, Hlc, MAX_DRIFT_MILLIS};
pub use log::{
    Damage, Log, LogError, MAX_LOG_BYTES, append_frame, create_log_folder, empty_log_bytes,
    log_folder, log_path, read_log, read_log_bytes, read_log_file,
};
pub use members::{Members, Role, allows};
pub use merge::merge;
pub use roster::{Roster, Standing};

use crate::crypto::{from_hex, random_bytes, to_hex};
use crate::index::{NodeId, NodeKind, validate_name};

/// Hex of a device's 32-byte Ed25519 public key.
const DEVICE_ID_LENGTH: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct DeviceId(String);

#[derive(Debug, PartialEq, Eq)]
pub struct InvalidDeviceId;

impl fmt::Display for InvalidDeviceId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("That device id is not valid.")
    }
}

impl std::error::Error for InvalidDeviceId {}

impl TryFrom<String> for DeviceId {
    type Error = InvalidDeviceId;

    /// Device ids name log files on disk, so only lowercase hex of the exact length is accepted.
    fn try_from(value: String) -> Result<Self, InvalidDeviceId> {
        let valid: bool = value.len() == DEVICE_ID_LENGTH
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        if valid {
            Ok(Self(value))
        } else {
            Err(InvalidDeviceId)
        }
    }
}

impl From<DeviceId> for String {
    fn from(id: DeviceId) -> Self {
        id.0
    }
}

impl DeviceId {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn of(key: &VerifyingKey) -> Self {
        Self(to_hex(key.as_bytes()))
    }

    /// The key that signs this device's log; `None` when the id is no Ed25519 key.
    #[must_use]
    pub fn verifying_key(&self) -> Option<VerifyingKey> {
        from_hex(&self.0).and_then(|bytes| VerifyingKey::from_bytes(&bytes).ok())
    }
}

/// What the header of a vault of format 2 says of its logs: the vault's id, and the device
/// that created it, whose log alone may open with `Genesis`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    pub vault: VaultId,
    pub genesis: DeviceId,
    /// The vault is a folder shared between people, where each may only do what `Members` says.
    pub is_shared: bool,
}

/// Names one vault among all, so a log can never be read as part of another vault.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct VaultId([u8; 32]);

impl VaultId {
    pub fn generate() -> anyhow::Result<Self> {
        Ok(Self(random_bytes()?))
    }

    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct InvalidVaultId;

impl fmt::Display for InvalidVaultId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("That vault id is not valid.")
    }
}

impl std::error::Error for InvalidVaultId {}

impl TryFrom<String> for VaultId {
    type Error = InvalidVaultId;

    fn try_from(value: String) -> Result<Self, InvalidVaultId> {
        from_hex(&value).map(Self).ok_or(InvalidVaultId)
    }
}

impl From<VaultId> for String {
    fn from(id: VaultId) -> Self {
        to_hex(&id.0)
    }
}

/// Where an item is: in a folder (`None` is the vault root), or in the Trash with the folder Put
/// Back returns it to. One field, so a move and a trash made at once cannot both win.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "in", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Place {
    Folder {
        parent: Option<NodeId>,
    },
    Trash {
        at: u64,
        from_parent: Option<NodeId>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Op {
    /// The first op of the log of the device that made the vault, naming that vault. Only one
    /// log of the vault starts so.
    Genesis {
        vault: VaultId,
    },
    /// The first op of the log of every other device that writes to the vault.
    DeviceJoin,
    /// The creator lets `device` take part: its changes may travel to the other devices. A `name`
    /// is what the author calls it, which counts from an approved device too. It is here, and not in
    /// an op of its own, as an older Fortress refuses a log with an op it does not know.
    DeviceAdd {
        device: DeviceId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// What the device whose log holds it calls itself.
    DeviceName {
        name: String,
    },
    /// `device` left the vault: its entries numbered past `last_seq` no longer count. It
    /// counts in the log of the creator, or of a device the creator approved.
    DeviceRemove {
        device: DeviceId,
        last_seq: u64,
    },
    /// A new item, with what never changes about it and its first name and place.
    Create {
        id: NodeId,
        name: String,
        place: Place,
        modified: u64,
        kind: NodeKind,
    },
    Rename {
        id: NodeId,
        name: String,
    },
    Place {
        id: NodeId,
        place: Place,
    },
    /// Items deleted for good, with everything inside them. Nothing brings them back.
    Purge {
        ids: Vec<NodeId>,
    },
    /// In a shared folder, `device` has `role` from its entry `after_seq` + 1 on. The grant with
    /// the highest `turn` wins.
    Grant {
        device: DeviceId,
        role: Role,
        after_seq: u64,
        turn: u64,
    },
    /// In a shared folder, what is written from now on is sealed with the key of this public name.
    /// The one with the highest `turn` wins.
    KeyChange {
        name: String,
        turn: u64,
        /// The removed devices its author knew of: any other may have received the key.
        without: BTreeSet<DeviceId>,
    },
    /// The name of a shared folder.
    FolderName {
        name: String,
    },
}

/// Most items one purge may name; a larger purge is split, so no frame grows past its limit.
pub const MAX_PURGE_IDS: usize = 10_000;

/// Hex of the public name of a key (`MasterKey::public_name`).
const KEY_NAME_LENGTH: usize = 64;

/// Longest name a device may give itself, in characters.
const MAX_DEVICE_NAME_CHARS: usize = 64;

/// Largest file an op may list, past what any Windows volume holds: the arithmetic on sizes then
/// never overflows.
const MAX_FILE_BYTES: u64 = 1 << 53;

const fn has_real_size(kind: &NodeKind) -> bool {
    match kind {
        NodeKind::File { size, .. } => *size <= MAX_FILE_BYTES,
        NodeKind::Folder => true,
    }
}

fn is_device_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.chars().count() <= MAX_DEVICE_NAME_CHARS
        && !name.chars().any(char::is_control)
}

impl Op {
    /// False for a name the index would refuse, a file no disk holds, a device name out of bounds, or a purge too large
    /// for one frame. Where a roster op may stand in a log is checked by `merge`, which sees the
    /// whole log.
    pub(crate) fn is_valid(&self) -> bool {
        match self {
            Self::Create { name, kind, .. } => validate_name(name).is_ok() && has_real_size(kind),
            Self::Rename { name, .. } | Self::FolderName { name } => validate_name(name).is_ok(),
            Self::KeyChange { name, .. } => name.len() == KEY_NAME_LENGTH,
            Self::Purge { ids } => ids.len() <= MAX_PURGE_IDS,
            Self::DeviceName { name }
            | Self::DeviceAdd {
                name: Some(name), ..
            } => is_device_name(name),
            Self::Place { .. }
            | Self::Genesis { .. }
            | Self::DeviceJoin
            | Self::DeviceAdd { .. }
            | Self::DeviceRemove { .. }
            | Self::Grant { .. } => true,
        }
    }

    /// True for the ops that say who belongs to the vault and change no item.
    pub(crate) const fn is_about_devices(&self) -> bool {
        matches!(
            self,
            Self::Genesis { .. }
                | Self::DeviceJoin
                | Self::DeviceAdd { .. }
                | Self::DeviceName { .. }
                | Self::DeviceRemove { .. }
                | Self::Grant { .. }
                | Self::KeyChange { .. }
                | Self::FolderName { .. }
        )
    }

    /// True for the ops that may only open a log.
    const fn starts_a_log(&self) -> bool {
        matches!(self, Self::Genesis { .. } | Self::DeviceJoin)
    }
}

/// One change as a device's log keeps it; the device and position come from the frame.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub hlc: Hlc,
    pub op: Op,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub device: DeviceId,
    /// 1 for a device's first entry, then one more for each.
    pub seq: u64,
    pub hlc: Hlc,
    pub op: Op,
}

/// Orders the changes to one field: the later clock wins, then the higher device id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Stamp<'a> {
    hlc: Hlc,
    device: &'a DeviceId,
}

impl Entry {
    fn stamp(&self) -> Stamp<'_> {
        Stamp {
            hlc: self.hlc,
            device: &self.device,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_larger_than_any_volume_is_no_valid_op() -> TestResult {
        let created = |size: u64| -> Result<Op, Box<dyn std::error::Error>> {
            Ok(Op::Create {
                id: NodeId::generate()?,
                name: "film.mkv".to_owned(),
                place: Place::Folder { parent: None },
                modified: 0,
                kind: NodeKind::File {
                    size,
                    mime: String::new(),
                    taken: None,
                    hash: None,
                    zone: None,
                },
            })
        };
        assert!(created(MAX_FILE_BYTES)?.is_valid());
        assert!(!created(MAX_FILE_BYTES + 1)?.is_valid());
        Ok(())
    }
    use crate::testing::TestResult;

    #[test]
    fn device_id_of_a_key_gives_back_that_key() -> TestResult {
        let key: VerifyingKey =
            ed25519_dalek::SigningKey::from_bytes(&random_bytes()?).verifying_key();
        assert_eq!(DeviceId::of(&key).verifying_key(), Some(key));
        Ok(())
    }

    #[test]
    fn vault_id_reads_back_what_it_writes_and_refuses_another_length() -> TestResult {
        let id: VaultId = VaultId::generate()?;
        let json: String = serde_json::to_string(&id)?;
        assert_eq!(json.len(), 66);
        assert_eq!(serde_json::from_str::<VaultId>(&json)?, id);
        assert!(serde_json::from_str::<VaultId>("\"00\"").is_err());
        Ok(())
    }

    #[test]
    fn device_id_accepts_only_64_lowercase_hex_digits() {
        let checks: [bool; 5] = [
            "a".repeat(64),
            "a".repeat(63),
            "A".repeat(64),
            "g".repeat(64),
            format!("{}/", "a".repeat(63)),
        ]
        .map(|text| DeviceId::try_from(text).is_ok());
        assert_eq!(checks, [true, false, false, false, false]);
    }

    #[test]
    fn roster_ops_read_back_what_they_write() -> TestResult {
        let ops: [Op; 5] = [
            Op::Genesis {
                vault: VaultId([1; 32]),
            },
            Op::DeviceJoin,
            Op::DeviceRemove {
                device: DeviceId::try_from("b".repeat(64))?,
                last_seq: 4,
            },
            Op::DeviceAdd {
                device: DeviceId::try_from("c".repeat(64))?,
                name: None,
            },
            Op::DeviceName {
                name: "Desk device".to_owned(),
            },
        ];
        let json: Vec<String> = ops
            .iter()
            .map(serde_json::to_string)
            .collect::<Result<_, _>>()?;
        assert_eq!(
            json,
            [
                format!(r#"{{"op":"genesis","vault":"{}"}}"#, "01".repeat(32)),
                r#"{"op":"deviceJoin"}"#.to_owned(),
                format!(
                    r#"{{"op":"deviceRemove","device":"{}","lastSeq":4}}"#,
                    "b".repeat(64)
                ),
                format!(r#"{{"op":"deviceAdd","device":"{}"}}"#, "c".repeat(64)),
                r#"{"op":"deviceName","name":"Desk device"}"#.to_owned(),
            ]
        );
        for (op, text) in ops.iter().zip(&json) {
            assert_eq!(&serde_json::from_str::<Op>(text)?, op);
        }
        Ok(())
    }

    #[test]
    fn entry_reads_back_what_it_writes() -> TestResult {
        let entry: Entry = Entry {
            device: DeviceId::try_from("0".repeat(64))?,
            seq: 1,
            hlc: Hlc {
                millis: 5,
                counter: 0,
            },
            op: Op::Place {
                id: NodeId::try_from("1".repeat(32))?,
                place: Place::Trash {
                    at: 9,
                    from_parent: None,
                },
            },
        };
        let json: String = serde_json::to_string(&entry)?;
        assert_eq!(
            json,
            r#"{"device":"0000000000000000000000000000000000000000000000000000000000000000","seq":1,"hlc":{"millis":5,"counter":0},"op":{"op":"place","id":"11111111111111111111111111111111","place":{"in":"trash","at":9,"fromParent":null}}}"#
        );
        assert_eq!(serde_json::from_str::<Entry>(&json)?, entry);
        Ok(())
    }
}
