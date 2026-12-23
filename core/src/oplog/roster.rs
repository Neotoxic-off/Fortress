//! Which devices' entries count. A log counts when its first entry opens it as a log must:
//! `Genesis` of the vault in the log of the device the header names as its creator, or
//! `DeviceJoin` in any other. An op that opens a log found later in it makes the log damaged,
//! so none of it counts. A `DeviceRemove` cuts the entries of the device it names after the
//! number it gives, when its author still counts at that point; the creator is never removed.

use std::collections::{BTreeMap, BTreeSet};

use super::{DeviceId, Entry, Op, Origin};

/// The entries of `ordered`, sorted as `merge` sorts them, that count in the vault `origin`
/// describes.
pub(super) fn counted<'a>(origin: &Origin, ordered: &[&'a Entry]) -> Vec<&'a Entry> {
    let members: BTreeSet<&DeviceId> = members(origin, ordered);
    let cuts: BTreeMap<&DeviceId, u64> = cuts(origin, ordered, &members);
    ordered
        .iter()
        .copied()
        .filter(|entry| members.contains(&entry.device) && within(&cuts, entry))
        .collect()
}

fn within(cuts: &BTreeMap<&DeviceId, u64>, entry: &Entry) -> bool {
    cuts.get(&entry.device)
        .is_none_or(|last| entry.seq <= *last)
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

/// The last entry each removed device keeps. Removals apply in merge order, and one counts
/// only while its own entry is within its author's cut, so a removed device removes no one.
fn cuts<'a>(
    origin: &Origin,
    ordered: &[&'a Entry],
    members: &BTreeSet<&DeviceId>,
) -> BTreeMap<&'a DeviceId, u64> {
    let mut cuts: BTreeMap<&DeviceId, u64> = BTreeMap::new();
    for entry in ordered
        .iter()
        .filter(|entry| members.contains(&entry.device))
    {
        let Op::DeviceRemove { device, last_seq } = &entry.op else {
            continue;
        };
        if *device != origin.genesis && within(&cuts, entry) {
            cuts.entry(device)
                .and_modify(|last| *last = (*last).min(*last_seq))
                .or_insert(*last_seq);
        }
    }
    cuts
}
