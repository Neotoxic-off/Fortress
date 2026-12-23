//! Which devices' entries count. A log counts when its first entry opens it as a log must:
//! `Genesis` of the vault in the log of the device the header names as its creator, or
//! `DeviceJoin` in any other. An op that opens a log found later in it makes the log damaged,
//! so none of it counts. A `DeviceRemove` cuts the entries of the device it names after the
//! number it gives, when its author still counts at that point (see `cuts`); the creator is
//! never removed.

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

/// A `DeviceRemove` from a log that counts: `author` wrote it as its entry `seq`.
#[derive(Clone, Copy)]
struct Removal<'a> {
    author: &'a DeviceId,
    seq: u64,
    device: &'a DeviceId,
    last_seq: u64,
}

impl Removal<'_> {
    /// True when its author is not cut before it in `cuts`.
    fn stands(&self, cuts: &BTreeMap<&DeviceId, u64>) -> bool {
        within(cuts, self.author, self.seq)
    }
}

/// The last entry each removed device keeps. Whether a removal counts depends on no stamp, which
/// its author chooses: the creator's removals come first, then the others by their place in
/// their author's log. A removal counts when its author is not cut before it and it cuts no
/// author of one that counts before its own removal; so in the final cuts every removal that
/// counts stands, and a removed device removes no one.
fn cuts<'a>(
    origin: &Origin,
    ordered: &[&'a Entry],
    members: &BTreeSet<&DeviceId>,
) -> BTreeMap<&'a DeviceId, u64> {
    let mut removals: Vec<Removal<'a>> = ordered
        .iter()
        .filter(|entry| members.contains(&entry.device))
        .filter_map(|entry| match &entry.op {
            Op::DeviceRemove { device, last_seq } if *device != origin.genesis => Some(Removal {
                author: &entry.device,
                seq: entry.seq,
                device,
                last_seq: *last_seq,
            }),
            _ => None,
        })
        .collect();
    removals.sort_by_key(|removal| {
        let by_creator: bool = *removal.author == origin.genesis;
        (
            !by_creator,
            removal.seq,
            removal.author,
            removal.device,
            removal.last_seq,
        )
    });
    let mut cuts: BTreeMap<&DeviceId, u64> = BTreeMap::new();
    let mut counted: Vec<Removal<'a>> = Vec::new();
    for removal in removals {
        if !removal.stands(&cuts) {
            continue;
        }
        let mut next: BTreeMap<&DeviceId, u64> = cuts.clone();
        next.entry(removal.device)
            .and_modify(|last| *last = (*last).min(removal.last_seq))
            .or_insert(removal.last_seq);
        if removal.stands(&next) && counted.iter().all(|earlier| earlier.stands(&next)) {
            cuts = next;
            counted.push(removal);
        }
    }
    cuts
}
