//! Which devices' entries count. A log counts when its first entry opens it as a log must: the
//! one `Genesis` of the vault, or `DeviceJoin`. An op that opens a log found later in it makes
//! the log damaged, so none of it counts. A `DeviceRemove` from a counted log cuts the entries
//! of the device it names after the number it gives.

use std::collections::{BTreeMap, BTreeSet};

use super::{DeviceId, Entry, Op, VaultId};

/// The entries of `ordered`, sorted as `merge` sorts them, that count in `vault`.
pub(super) fn counted<'a>(vault: &VaultId, ordered: &[&'a Entry]) -> Vec<&'a Entry> {
    let members: BTreeSet<&DeviceId> = members(vault, ordered);
    let cuts: BTreeMap<&DeviceId, u64> = cuts(ordered, &members);
    ordered
        .iter()
        .copied()
        .filter(|entry| members.contains(&entry.device))
        .filter(|entry| {
            cuts.get(&entry.device)
                .is_none_or(|last| entry.seq <= *last)
        })
        .collect()
}

/// Devices whose log opens with `DeviceJoin`, and the one whose log opens with the earliest
/// `Genesis` of `vault`; never one whose log opens a second time.
fn members<'a>(vault: &VaultId, ordered: &[&'a Entry]) -> BTreeSet<&'a DeviceId> {
    let mut first: BTreeMap<&DeviceId, &Op> = BTreeMap::new();
    let mut damaged: BTreeSet<&DeviceId> = BTreeSet::new();
    for entry in ordered {
        if entry.seq == 1 {
            first.entry(&entry.device).or_insert(&entry.op);
        } else if entry.op.starts_a_log() {
            damaged.insert(&entry.device);
        }
    }
    first.retain(|device, _| !damaged.contains(device));
    let genesis: Option<&DeviceId> = ordered
        .iter()
        .find(|entry| {
            first.get(&entry.device) == Some(&&entry.op)
                && entry.op == (Op::Genesis { vault: *vault })
        })
        .map(|entry| &entry.device);
    first
        .into_iter()
        .filter(|(device, op)| **op == Op::DeviceJoin || genesis == Some(*device))
        .map(|(device, _)| device)
        .collect()
}

/// The last entry each removed device keeps; of several removals, the earliest cut.
fn cuts<'a>(ordered: &[&'a Entry], members: &BTreeSet<&DeviceId>) -> BTreeMap<&'a DeviceId, u64> {
    let mut cuts: BTreeMap<&DeviceId, u64> = BTreeMap::new();
    for entry in ordered
        .iter()
        .filter(|entry| members.contains(&entry.device))
    {
        if let Op::DeviceRemove { device, last_seq } = &entry.op {
            cuts.entry(device)
                .and_modify(|last| *last = (*last).min(*last_seq))
                .or_insert(*last_seq);
        }
    }
    cuts
}
