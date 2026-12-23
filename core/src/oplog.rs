//! The change log of vault format 2. Each device appends what it changes to its own log; the
//! index is what `merge` rebuilds from every log, the same on each device whatever order the
//! entries arrived in. An entry states the value a field took, not the action that set it.

mod hlc;
mod merge;

use std::fmt;

use serde::{Deserialize, Serialize};

pub use hlc::{ClockError, Hlc, MAX_DRIFT_MILLIS};
pub use merge::merge;

use crate::index::{NodeId, NodeKind};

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
        let valid = value.len() == DEVICE_ID_LENGTH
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
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Op {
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
    use crate::testing::TestResult;

    #[test]
    fn device_id_accepts_only_64_lowercase_hex_digits() {
        let checks = [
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
    fn entry_reads_back_what_it_writes() -> TestResult {
        let entry = Entry {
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
        let json = serde_json::to_string(&entry)?;
        assert_eq!(
            json,
            r#"{"device":"0000000000000000000000000000000000000000000000000000000000000000","seq":1,"hlc":{"millis":5,"counter":0},"op":{"op":"place","id":"11111111111111111111111111111111","place":{"in":"trash","at":9,"fromParent":null}}}"#
        );
        assert_eq!(serde_json::from_str::<Entry>(&json)?, entry);
        Ok(())
    }
}
