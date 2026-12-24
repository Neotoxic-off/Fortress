//! Which devices' entries count. A log counts when its first entry opens it as a log must:
//! `Genesis` of the vault in the log of the device the header names as its creator, or
//! `DeviceJoin` in any other. An op that opens a log found later in it makes the log damaged,
//! so none of it counts. Only the creator removes a device: its
//! `DeviceRemove` cuts the entries of the device it names after the number it gives. A
//! removal from any other log is ignored, and the creator is never removed. Only the creator
//! approves a device too (`DeviceAdd`): that changes nothing in the merge, and tells whose log
//! may travel to the other devices (`Roster`).

use std::collections::{BTreeMap, BTreeSet};

use super::{DeviceId, Entry, Op, Origin};

/// What a device is to the vault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// It created the vault, or re-keyed it last.
    Creator,
    /// The creator let it take part.
    Approved,
    /// The creator did not approve it yet.
    Waiting,
    /// The creator removed it, for good.
    Removed,
}

/// Who the devices of a vault are, from the entries of its logs.
pub struct Roster {
    creator: DeviceId,
    approved: BTreeSet<DeviceId>,
    /// Each removed device, with the last of its entries that counts.
    removed: BTreeMap<DeviceId, u64>,
    names: BTreeMap<DeviceId, String>,
    creator_log_whole: bool,
}

impl Roster {
    /// The devices of the vault `origin` describes, whatever the order of `entries`.
    /// `creator_log_whole` is false when the creator's log is missing or damaged: a removal may
    /// then be lost, so no device counts as approved.
    #[must_use]
    pub fn of(origin: &Origin, entries: &[Entry], creator_log_whole: bool) -> Self {
        let mut ordered: Vec<&Entry> = entries.iter().collect();
        ordered.sort_by_key(|entry| (&entry.device, entry.seq));
        let members: BTreeSet<&DeviceId> = members(origin, &ordered);
        let removed: BTreeMap<&DeviceId, u64> = cuts(origin, &ordered, &members);
        let mut approved: BTreeSet<DeviceId> = BTreeSet::new();
        let mut names: BTreeMap<DeviceId, String> = BTreeMap::new();
        for entry in counted(origin, &ordered) {
            match &entry.op {
                Op::DeviceAdd { device } if entry.device == origin.genesis => {
                    approved.insert(device.clone());
                }
                Op::DeviceName { name } => {
                    names.insert(entry.device.clone(), name.clone());
                }
                _ => {}
            }
        }
        Self {
            creator: origin.genesis.clone(),
            approved,
            removed: removed
                .into_iter()
                .map(|(device, last)| (device.clone(), last))
                .collect(),
            names,
            creator_log_whole,
        }
    }

    /// A removal is final: no approval, before or after it, brings the device back.
    #[must_use]
    pub fn standing(&self, device: &DeviceId) -> Standing {
        if *device == self.creator {
            Standing::Creator
        } else if self.removed.contains_key(device) {
            Standing::Removed
        } else if self.creator_log_whole && self.approved.contains(device) {
            Standing::Approved
        } else {
            Standing::Waiting
        }
    }

    /// What `device` last called itself.
    #[must_use]
    pub fn name(&self, device: &DeviceId) -> Option<&str> {
        self.names.get(device).map(String::as_str)
    }

    /// The creator and every device it approved or removed; one may come twice.
    pub fn devices(&self) -> impl Iterator<Item = &DeviceId> {
        std::iter::once(&self.creator)
            .chain(&self.approved)
            .chain(self.removed.keys())
    }
}

/// The entries of `ordered`, sorted as `merge` sorts them, that count in the vault `origin`
/// describes.
pub(super) fn counted<'a>(origin: &Origin, ordered: &[&'a Entry]) -> Vec<&'a Entry> {
    let members: BTreeSet<&DeviceId> = members(origin, ordered);
    let cuts: BTreeMap<&DeviceId, u64> = cuts(origin, ordered, &members);
    ordered
        .iter()
        .copied()
        .filter(|entry| members.contains(&entry.device) && within(&cuts, &entry.device, entry.seq))
        .collect()
}

fn within(cuts: &BTreeMap<&DeviceId, u64>, device: &DeviceId, seq: u64) -> bool {
    cuts.get(device).is_none_or(|last| seq <= *last)
}

/// The creator, when its log opens with `Genesis` of the vault, and the devices whose log
/// opens with `DeviceJoin`; never one whose log opens a second time.
fn members<'a>(origin: &Origin, ordered: &[&'a Entry]) -> BTreeSet<&'a DeviceId> {
    let mut first: BTreeMap<&DeviceId, &Op> = BTreeMap::new();
    let mut damaged: BTreeSet<&DeviceId> = BTreeSet::new();
    for entry in ordered {
        if entry.seq == 1 {
            first.entry(&entry.device).or_insert(&entry.op);
        } else if entry.op.starts_a_log() {
            damaged.insert(&entry.device);
        }
    }
    let genesis: Op = Op::Genesis {
        vault: origin.vault,
    };
    first
        .into_iter()
        .filter(|(device, _)| !damaged.contains(device))
        .filter(|(device, op)| {
            if *device == &origin.genesis {
                **op == genesis
            } else {
                **op == Op::DeviceJoin
            }
        })
        .map(|(device, _)| device)
        .collect()
}

/// The last entry each removed device keeps. Only the creator, when its log counts, removes a device: a
/// `DeviceRemove` from any other log is ignored, and the creator is never removed. Two removals
/// of one device keep the lower number.
fn cuts<'a>(
    origin: &Origin,
    ordered: &[&'a Entry],
    members: &BTreeSet<&DeviceId>,
) -> BTreeMap<&'a DeviceId, u64> {
    let mut cuts: BTreeMap<&DeviceId, u64> = BTreeMap::new();
    if !members.contains(&origin.genesis) {
        return cuts;
    }
    for entry in ordered
        .iter()
        .filter(|entry| entry.device == origin.genesis)
    {
        if let Op::DeviceRemove { device, last_seq } = &entry.op
            && *device != origin.genesis
        {
            cuts.entry(device)
                .and_modify(|last| *last = (*last).min(*last_seq))
                .or_insert(*last_seq);
        }
    }
    cuts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oplog::{Hlc, VaultId};
    use crate::testing::TestResult;

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

    fn device(letter: &str) -> Fallible<DeviceId> {
        Ok(DeviceId::try_from(letter.repeat(64))?)
    }

    fn entry(letter: &str, seq: u64, op: Op) -> Fallible<Entry> {
        Ok(Entry {
            device: device(letter)?,
            seq,
            hlc: Hlc {
                millis: seq,
                counter: 0,
            },
            op,
        })
    }

    /// Creator "a", and "b" and "c" that joined; then `more`.
    fn roster(more: Vec<Entry>) -> Fallible<Roster> {
        roster_when(more, true)
    }

    fn roster_when(more: Vec<Entry>, creator_log_whole: bool) -> Fallible<Roster> {
        let vault: VaultId = VaultId::generate()?;
        let origin: Origin = Origin {
            vault,
            genesis: device("a")?,
        };
        let mut entries: Vec<Entry> = more;
        entries.push(entry("c", 1, Op::DeviceJoin)?);
        entries.push(entry("b", 1, Op::DeviceJoin)?);
        entries.push(entry("a", 1, Op::Genesis { vault })?);
        Ok(Roster::of(&origin, &entries, creator_log_whole))
    }

    fn add(letter: &str) -> Fallible<Op> {
        Ok(Op::DeviceAdd {
            device: device(letter)?,
        })
    }

    fn remove(letter: &str, last_seq: u64) -> Fallible<Op> {
        Ok(Op::DeviceRemove {
            device: device(letter)?,
            last_seq,
        })
    }

    #[test]
    fn only_an_approval_in_the_log_of_the_creator_counts() -> TestResult {
        let roster: Roster = roster(vec![
            entry("a", 2, add("b")?)?,
            entry("b", 2, add("c")?)?,
            entry("c", 2, add("c")?)?,
        ])?;
        let standings: [Standing; 3] =
            [device("a")?, device("b")?, device("c")?].map(|id| roster.standing(&id));
        assert_eq!(
            standings,
            [Standing::Creator, Standing::Approved, Standing::Waiting]
        );
        Ok(())
    }

    #[test]
    fn no_approval_brings_a_removed_device_back() -> TestResult {
        let roster: Roster = roster(vec![
            entry("a", 2, add("b")?)?,
            entry("a", 3, remove("b", 1)?)?,
            entry("a", 4, add("b")?)?,
        ])?;
        assert_eq!(roster.standing(&device("b")?), Standing::Removed);
        Ok(())
    }

    #[test]
    fn no_device_is_approved_while_the_log_of_the_creator_is_not_whole() -> TestResult {
        let roster: Roster = roster_when(vec![entry("a", 2, add("b")?)?], false)?;
        assert_eq!(roster.standing(&device("b")?), Standing::Waiting);
        Ok(())
    }

    #[test]
    fn a_device_has_the_last_name_it_gave_before_it_was_removed() -> TestResult {
        let name = |name: &str| Op::DeviceName {
            name: name.to_owned(),
        };
        let roster: Roster = roster(vec![
            entry("b", 4, name("Too late"))?,
            entry("b", 3, name("Laptop"))?,
            entry("b", 2, name("PC"))?,
            entry("a", 2, remove("b", 3)?)?,
        ])?;
        assert_eq!(roster.name(&device("b")?), Some("Laptop"));
        assert_eq!(roster.name(&device("c")?), None);
        Ok(())
    }
}
