//! Rebuilds the index from the entries of every device. Each field takes its latest value;
//! a purge beats everything; then the tree is made whole again the same way on every device:
//! an item whose folder is gone goes to the Trash, a loop of folders is cut, and items that
//! ended up with the same name in one folder are numbered.

use std::collections::{BTreeMap, BTreeSet};

use super::{Entry, MAX_DRIFT_MILLIS, Op, Origin, Place, Stamp, roster};
use crate::index::{Index, Node, NodeId, NodeKind, Trashed, name_key, numbered_name};

const MILLIS_PER_SECOND: u64 = 1000;
/// The last second of the year 9999: what someone in a shared folder writes past it is no date.
const LATEST_SECOND: u64 = 253_402_300_799;
/// Deepest folder of a shared folder, so that what one person nests never fills memory with paths.
const MOST_DEPTH: usize = 64;

struct Draft<'a> {
    name: String,
    name_stamp: Stamp<'a>,
    place: Place,
    place_stamp: Stamp<'a>,
    modified: u64,
    kind: NodeKind,
}

type Drafts<'a> = BTreeMap<NodeId, Draft<'a>>;

/// The index the entries of the vault `origin` describes, on a device whose wall clock reads
/// `now`. Any set of entries gives one, in any order, with repeats; only the entries of logs that
/// count (`roster`) are applied. No entry is left out: one stamped further than
/// `MAX_DRIFT_MILLIS` past `now` is applied before every other (`rank`), so a device whose clock
/// is set ahead wins no conflict until the clock reaches its stamps.
#[must_use]
pub fn merge(origin: &Origin, entries: &[Entry], now: u64) -> Index {
    let latest: u64 = now.saturating_add(MAX_DRIFT_MILLIS);
    let mut ordered: Vec<&Entry> = entries.iter().collect();
    // The op settles ties, which only a device that forked its log can make, so no order of
    // arrival can change the result.
    ordered.sort_by(|left, right| {
        (rank(left, latest), left.stamp(), left.seq, &left.op).cmp(&(
            rank(right, latest),
            right.stamp(),
            right.seq,
            &right.op,
        ))
    });
    ordered.dedup();
    let counted: Vec<&Entry> = roster::counted(origin, &ordered);
    let (mut drafts, purged): (BTreeMap<NodeId, Draft<'_>>, BTreeSet<NodeId>) = replay(&counted);
    drafts.retain(|id, _| !purged.contains(id));
    rehome_orphans(&mut drafts);
    cut_loops(&mut drafts);
    if origin.is_shared {
        cut_depths(&mut drafts);
        cut_dates(&mut drafts);
    }
    let names: BTreeMap<NodeId, String> = settled_names(&drafts);
    Index::from_parts(into_nodes(drafts, &names), purged)
}

/// Where `entry` goes before its stamp is compared: creations first, so every edit finds its
/// item, then edits stamped past `latest`, then the rest. A roster op is never held back: who
/// belongs to the vault does not depend on stamps.
fn rank(entry: &Entry, latest: u64) -> (bool, bool) {
    let in_reach: bool = entry.hlc.millis <= latest || entry.op.is_about_devices();
    (!matches!(entry.op, Op::Create { .. }), in_reach)
}

/// Applies the entries oldest first, so each field ends with its latest value.
fn replay<'a>(ordered: &[&'a Entry]) -> (Drafts<'a>, BTreeSet<NodeId>) {
    let mut drafts: BTreeMap<NodeId, Draft<'_>> = Drafts::new();
    let mut purged: BTreeSet<NodeId> = BTreeSet::new();
    for entry in ordered {
        let stamp: Stamp<'_> = entry.stamp();
        match &entry.op {
            Op::Create {
                id,
                name,
                place,
                modified,
                kind,
            } => {
                drafts.entry(id.clone()).or_insert_with(|| Draft {
                    name: name.clone(),
                    name_stamp: stamp,
                    place: place.clone(),
                    place_stamp: stamp,
                    modified: *modified,
                    kind: kind.clone(),
                });
            }
            Op::Rename { id, name } => {
                if let Some(draft) = drafts.get_mut(id) {
                    (draft.name, draft.name_stamp) = (name.clone(), stamp);
                }
            }
            Op::Place { id, place } => {
                if let Some(draft) = drafts.get_mut(id) {
                    (draft.place, draft.place_stamp) = (place.clone(), stamp);
                }
            }
            Op::Purge { ids } => purged.extend(ids.iter().cloned()),
            Op::Genesis { .. }
            | Op::DeviceJoin
            | Op::DeviceAdd { .. }
            | Op::DeviceName { .. }
            | Op::DeviceRemove { .. }
            | Op::Grant { .. }
            | Op::KeyChange { .. }
            | Op::FolderName { .. } => {}
        }
    }
    (drafts, purged)
}

fn parent_of<'d>(draft: &'d Draft<'_>) -> Option<&'d NodeId> {
    match &draft.place {
        Place::Folder { parent } => parent.as_ref(),
        Place::Trash { .. } => None,
    }
}

fn is_folder(drafts: &Drafts<'_>, id: &NodeId) -> bool {
    drafts
        .get(id)
        .is_some_and(|draft| matches!(draft.kind, NodeKind::Folder))
}

/// An item whose folder was deleted for good, or never was a folder, goes to the Trash.
fn rehome_orphans(drafts: &mut Drafts<'_>) {
    let orphans: Vec<NodeId> = drafts
        .iter()
        .filter(|(_, draft)| parent_of(draft).is_some_and(|parent| !is_folder(drafts, parent)))
        .map(|(id, _)| id.clone())
        .collect();
    for id in orphans {
        if let Some(draft) = drafts.get_mut(&id) {
            draft.place = Place::Trash {
                at: draft.place_stamp.hlc.millis / MILLIS_PER_SECOND,
                from_parent: None,
            };
        }
    }
}

/// Two moves made apart can put folders inside each other; the latest move in a loop goes to
/// the root instead.
fn cut_loops(drafts: &mut Drafts<'_>) {
    for id in latest_move_of_each_loop(drafts) {
        if let Some(draft) = drafts.get_mut(&id) {
            draft.place = Place::Folder { parent: None };
        }
    }
}

/// What is nested deeper than `MOST_DEPTH` goes to the root, with all it holds.
fn cut_depths(drafts: &mut Drafts<'_>) {
    let mut inside: BTreeMap<&NodeId, Vec<&NodeId>> = BTreeMap::new();
    let mut pending: Vec<(&NodeId, usize)> = Vec::new();
    for (id, draft) in &*drafts {
        match parent_of(draft) {
            Some(parent) => inside.entry(parent).or_default().push(id),
            None => pending.push((id, 1)),
        }
    }
    let mut too_deep: Vec<NodeId> = Vec::new();
    while let Some((id, depth)) = pending.pop() {
        let depth: usize = if depth > MOST_DEPTH {
            too_deep.push(id.clone());
            1
        } else {
            depth
        };
        let held: &[&NodeId] = inside.get(id).map_or(&[], Vec::as_slice);
        pending.extend(held.iter().map(|child| (*child, depth + 1)));
    }
    for id in too_deep {
        if let Some(draft) = drafts.get_mut(&id) {
            draft.place = Place::Folder { parent: None };
        }
    }
}

fn cut_dates(drafts: &mut Drafts<'_>) {
    for draft in drafts.values_mut() {
        draft.modified = draft.modified.min(LATEST_SECOND);
        if let Place::Trash { at, .. } = &mut draft.place {
            *at = (*at).min(LATEST_SECOND);
        }
    }
}

/// Each item has one folder at most, so no two loops share an item. Every item is walked once: a
/// hostile device may send very many.
fn latest_move_of_each_loop(drafts: &Drafts<'_>) -> Vec<NodeId> {
    let mut latest: Vec<NodeId> = Vec::new();
    let mut walked: BTreeSet<&NodeId> = BTreeSet::new();
    for start in drafts.keys() {
        let mut path: Vec<&NodeId> = Vec::new();
        let mut current: Option<&NodeId> = Some(start);
        while let Some(id) = current.filter(|id| walked.insert(id)) {
            path.push(id);
            current = drafts.get(id).and_then(parent_of);
        }
        // The walk ended on an item of this same path: from there on, the path is a loop.
        let latest_move: Option<&&NodeId> = path
            .iter()
            .skip_while(|id| Some(**id) != current)
            .max_by_key(|id| drafts.get(**id).map(|draft| draft.place_stamp));
        latest.extend(latest_move.map(|id| (*id).clone()));
    }
    latest
}

/// The name each item ends with. Outside the Trash, names in one folder differ by more than
/// case: of items that share one, the earliest named keeps it and the others get a number.
fn settled_names(drafts: &Drafts<'_>) -> BTreeMap<NodeId, String> {
    let mut by_folder: BTreeMap<Option<&NodeId>, Vec<(&NodeId, &Draft<'_>)>> = BTreeMap::new();
    for (id, draft) in drafts {
        if let Place::Folder { parent } = &draft.place {
            by_folder
                .entry(parent.as_ref())
                .or_default()
                .push((id, draft));
        }
    }
    let mut names: BTreeMap<NodeId, String> = BTreeMap::new();
    for mut items in by_folder.into_values() {
        items.sort_by_key(|(id, draft)| (draft.name_stamp, *id));
        let mut taken: BTreeSet<String> = items
            .iter()
            .map(|(_, draft)| name_key(&draft.name))
            .collect();
        let mut kept: BTreeSet<String> = BTreeSet::new();
        let mut numbers: BTreeMap<String, u64> = BTreeMap::new();
        for (id, draft) in items {
            let name: String = if kept.insert(name_key(&draft.name)) {
                draft.name.clone()
            } else {
                free_name(&draft.name, &mut taken, &mut numbers)
            };
            kept.insert(name_key(&name));
            names.insert(id.clone(), name);
        }
    }
    names
}

/// `name` with the first number, from 2, that makes it differ from every name `taken`. `numbers`
/// keeps the last one given for each name, so that very many items of one name take no longer each.
fn free_name(
    name: &str,
    taken: &mut BTreeSet<String>,
    numbers: &mut BTreeMap<String, u64>,
) -> String {
    let number: &mut u64 = numbers.entry(name_key(name)).or_insert(1);
    loop {
        *number += 1;
        let candidate: String = numbered_name(name, *number);
        if taken.insert(name_key(&candidate)) {
            return candidate;
        }
    }
}

fn into_nodes(drafts: Drafts<'_>, names: &BTreeMap<NodeId, String>) -> Vec<Node> {
    drafts
        .into_iter()
        .map(|(id, draft)| {
            let (parent, trashed): (Option<NodeId>, Option<Trashed>) = match draft.place {
                Place::Folder { parent } => (parent, None),
                Place::Trash { at, from_parent } => (None, Some(Trashed { at, from_parent })),
            };
            Node {
                name: names.get(&id).cloned().unwrap_or(draft.name),
                id,
                parent,
                modified: draft.modified,
                kind: draft.kind,
                trashed,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::oplog::{DeviceId, Hlc, VaultId};
    use crate::testing::TestResult;

    const IDS: u8 = 6;
    const NAMES: [&str; 4] = ["a.txt", "A.TXT", "b", "a (2).txt"];

    fn device(number: u8) -> DeviceId {
        DeviceId(format!("{number:064x}"))
    }

    /// Always 32 lowercase hex digits, so always a valid id.
    fn id(number: u8) -> NodeId {
        NodeId::try_from(format!("{number:032x}")).unwrap_or_else(|_| unreachable!())
    }

    const VAULT: VaultId = VaultId([7; 32]);
    fn origin() -> Origin {
        Origin {
            vault: VAULT,
            genesis: device(1),
            is_shared: false,
        }
    }

    /// The wall clock of the merging device in most tests: past every stamp they use.
    const NOW: u64 = 1_000_000;

    /// Devices whose logs `merged` opens.
    const MEMBERS: u8 = 3;

    fn opening(from: u8, millis: u64, op: Op) -> Entry {
        Entry {
            device: device(from),
            seq: 1,
            hlc: Hlc { millis, counter: 0 },
            op,
        }
    }

    /// The entry numbered `seq` after the one that opens the log.
    fn entry(from: u8, seq: u64, millis: u64, op: Op) -> Entry {
        Entry {
            seq: seq + 1,
            ..opening(from, millis, op)
        }
    }

    /// Merges `entries` after the openings of the logs of devices 1 to `MEMBERS`: the vault's
    /// `Genesis` for device 1, `DeviceJoin` for the others.
    fn merged(entries: &[Entry]) -> Index {
        merged_at(entries, NOW)
    }

    /// Like `merged`, on a device whose wall clock reads `now`.
    fn merged_at(entries: &[Entry], now: u64) -> Index {
        let mut all: Vec<Entry> = vec![opening(1, 0, Op::Genesis { vault: VAULT })];
        all.extend((2..=MEMBERS).map(|from| opening(from, 0, Op::DeviceJoin)));
        all.extend_from_slice(entries);
        merge(&origin(), &all, now)
    }

    fn create(number: u8, name: &str, place: Place, kind: NodeKind) -> Op {
        Op::Create {
            id: id(number),
            name: name.to_owned(),
            place,
            modified: 1,
            kind,
        }
    }

    fn in_folder(parent: Option<u8>) -> Place {
        Place::Folder {
            parent: parent.map(id),
        }
    }

    fn text_file() -> NodeKind {
        NodeKind::File {
            size: 1,
            mime: "text/plain".to_owned(),
            taken: None,
            hash: None,
            zone: None,
        }
    }

    fn folder(number: u8, name: &str, parent: Option<u8>) -> Op {
        create(number, name, in_folder(parent), NodeKind::Folder)
    }

    fn file(number: u8, name: &str, parent: Option<u8>) -> Op {
        create(number, name, in_folder(parent), text_file())
    }

    fn move_to(number: u8, parent: Option<u8>) -> Op {
        Op::Place {
            id: id(number),
            place: Place::Folder {
                parent: parent.map(id),
            },
        }
    }

    fn rename(number: u8, name: &str) -> Op {
        Op::Rename {
            id: id(number),
            name: name.to_owned(),
        }
    }

    fn node(index: &Index, number: u8) -> Result<&Node, crate::index::IndexError> {
        index.get(&id(number))
    }

    #[test]
    fn the_later_of_two_renames_wins_and_equal_clocks_go_to_the_higher_device() -> TestResult {
        let base: Entry = entry(1, 1, 10, file(1, "a.txt", None));
        let later: Index = merged(&[
            base.clone(),
            entry(2, 1, 30, rename(1, "late")),
            entry(1, 2, 20, rename(1, "early")),
        ]);
        assert_eq!(node(&later, 1)?.name, "late");
        let tied: Index = merged(&[
            base,
            entry(2, 1, 20, rename(1, "two")),
            entry(1, 2, 20, rename(1, "one")),
        ]);
        assert_eq!(node(&tied, 1)?.name, "two");
        Ok(())
    }

    #[test]
    fn a_purge_beats_a_later_rename_and_leaves_a_tombstone() {
        let index: Index = merged(&[
            entry(1, 1, 10, file(1, "a.txt", None)),
            entry(1, 2, 20, Op::Purge { ids: vec![id(1)] }),
            entry(2, 1, 30, rename(1, "renamed")),
        ]);
        assert!(node(&index, 1).is_err());
        assert!(index.is_purged(&id(1)));
    }

    #[test]
    fn an_item_added_to_a_folder_purged_meanwhile_goes_to_the_trash() -> TestResult {
        let index: Index = merged(&[
            entry(1, 1, 10, folder(1, "F", None)),
            entry(1, 2, 20, Op::Purge { ids: vec![id(1)] }),
            entry(2, 1, 21, file(2, "new.txt", Some(1))),
        ]);
        let orphan: &Node = node(&index, 2)?;
        assert_eq!(orphan.parent, None);
        assert_eq!(
            orphan.trashed,
            Some(Trashed {
                at: 0,
                from_parent: None
            })
        );
        Ok(())
    }

    #[test]
    fn two_moves_that_make_a_loop_put_the_later_mover_at_the_root() -> TestResult {
        let index: Index = merged(&[
            entry(1, 1, 10, folder(1, "A", None)),
            entry(1, 2, 11, folder(2, "B", None)),
            entry(1, 3, 20, move_to(1, Some(2))),
            entry(2, 1, 30, move_to(2, Some(1))),
        ]);
        assert_eq!(node(&index, 2)?.parent, None);
        assert_eq!(node(&index, 1)?.parent, Some(id(2)));
        Ok(())
    }

    #[test]
    fn items_named_alike_in_one_folder_keep_the_earliest_and_number_the_others() -> TestResult {
        let index: Index = merged(&[
            entry(1, 1, 10, file(1, "a.txt", None)),
            entry(2, 1, 11, file(2, "A.TXT", None)),
            entry(3, 1, 12, file(3, "a (2).txt", None)),
        ]);
        assert_eq!(node(&index, 1)?.name, "a.txt");
        assert_eq!(node(&index, 2)?.name, "A (3).TXT");
        assert_eq!(node(&index, 3)?.name, "a (2).txt");
        Ok(())
    }

    /// Any 32 hex digits, for more items than `id` can name.
    fn wide_id(number: u64) -> NodeId {
        NodeId::try_from(format!("{number:032x}")).unwrap_or_else(|_| unreachable!())
    }

    /// Far more items than a merge that compares each with all the others ends in time: the vault
    /// cannot lock while it merges.
    const VERY_MANY: u64 = 100_000;

    #[test]
    fn very_many_items_of_one_name_are_numbered_in_turn() -> TestResult {
        let entries: Vec<Entry> = (1..=VERY_MANY)
            .map(|number| {
                let op: Op = Op::Create {
                    id: wide_id(number),
                    name: "a.txt".to_owned(),
                    place: in_folder(None),
                    modified: 1,
                    kind: text_file(),
                };
                entry(1, number, number, op)
            })
            .collect();
        let index: Index = merged(&entries);
        assert_eq!(index.get(&wide_id(1))?.name, "a.txt");
        assert_eq!(
            index.get(&wide_id(VERY_MANY))?.name,
            format!("a ({VERY_MANY}).txt")
        );
        Ok(())
    }

    #[test]
    fn very_many_loops_are_each_cut_at_their_latest_move() -> TestResult {
        let inside = |parent: u64| Place::Folder {
            parent: Some(wide_id(parent)),
        };
        let entries: Vec<Entry> = (1..=VERY_MANY)
            .map(|number| {
                // 1 and 2 hold each other, as do 3 and 4...
                let other: u64 = ((number - 1) ^ 1) + 1;
                let op: Op = Op::Create {
                    id: wide_id(number),
                    name: number.to_string(),
                    place: inside(other),
                    modified: 1,
                    kind: NodeKind::Folder,
                };
                entry(1, number, number, op)
            })
            .collect();
        let index: Index = merged(&entries);
        assert_eq!(index.get(&wide_id(VERY_MANY))?.parent, None);
        assert_eq!(
            index.get(&wide_id(VERY_MANY - 1))?.parent,
            Some(wide_id(VERY_MANY))
        );
        assert_eq!(index.get(&wide_id(2))?.parent, None);
        Ok(())
    }

    #[test]
    fn a_trashed_item_keeps_its_name_beside_a_live_one() -> TestResult {
        let trash: Op = Op::Place {
            id: id(1),
            place: Place::Trash {
                at: 5,
                from_parent: None,
            },
        };
        let index: Index = merged(&[
            entry(1, 1, 10, file(1, "a.txt", None)),
            entry(1, 2, 20, trash),
            entry(2, 1, 30, file(2, "a.txt", None)),
        ]);
        assert_eq!(node(&index, 1)?.name, "a.txt");
        assert_eq!(node(&index, 2)?.name, "a.txt");
        Ok(())
    }

    #[test]
    fn changes_to_an_item_never_created_are_ignored() {
        let index: Index = merged(&[
            entry(1, 1, 10, rename(1, "ghost")),
            entry(1, 2, 11, move_to(1, None)),
        ]);
        assert_eq!(index.nodes().count(), 0);
    }

    #[test]
    fn a_log_counts_only_when_it_opens_with_device_join_or_the_earliest_genesis_of_the_vault() {
        let other_vault: VaultId = VaultId([8; 32]);
        let openings: [Op; 4] = [
            Op::DeviceJoin,
            Op::Genesis { vault: VAULT },
            Op::Genesis { vault: other_vault },
            file(9, "first.txt", None),
        ];
        let counted: Vec<bool> = openings
            .into_iter()
            .map(|op| {
                let index: Index =
                    merged(&[opening(4, 5, op), entry(4, 1, 10, file(1, "a.txt", None))]);
                node(&index, 1).is_ok()
            })
            .collect();
        assert_eq!(counted, [true, false, false, false]);
    }

    #[test]
    fn only_the_creator_named_by_the_header_may_open_its_log_with_genesis() {
        let index: Index = merge(
            &origin(),
            &[
                opening(2, 0, Op::Genesis { vault: VAULT }),
                entry(2, 1, 10, file(2, "taken over.txt", None)),
                opening(1, 5, Op::Genesis { vault: VAULT }),
                entry(1, 1, 10, file(1, "first.txt", None)),
            ],
            NOW,
        );
        assert!(node(&index, 1).is_ok());
        assert!(node(&index, 2).is_err());
    }

    #[test]
    fn a_log_that_opens_a_second_time_is_damaged_and_none_of_it_counts() {
        let reopenings: [Op; 2] = [Op::Genesis { vault: VAULT }, Op::DeviceJoin];
        let counted: Vec<bool> = reopenings
            .into_iter()
            .map(|op| {
                let index: Index =
                    merged(&[entry(2, 1, 10, file(1, "a.txt", None)), entry(2, 2, 20, op)]);
                node(&index, 1).is_ok()
            })
            .collect();
        assert_eq!(counted, [false, false]);
    }

    #[test]
    fn a_removed_device_keeps_its_entries_up_to_the_cut_only() {
        let remove: Op = Op::DeviceRemove {
            device: device(2),
            last_seq: 2,
        };
        let index: Index = merged(&[
            entry(2, 1, 10, file(1, "kept.txt", None)),
            entry(2, 2, 11, file(2, "cut.txt", None)),
            entry(1, 1, 30, remove),
        ]);
        assert!(node(&index, 1).is_ok());
        assert!(node(&index, 2).is_err());
    }

    #[test]
    fn a_removal_from_a_log_that_does_not_count_is_ignored() {
        let remove: Op = Op::DeviceRemove {
            device: device(2),
            last_seq: 1,
        };
        let index: Index = merged(&[
            entry(2, 1, 10, file(1, "kept.txt", None)),
            entry(4, 1, 30, remove),
        ]);
        assert!(node(&index, 1).is_ok());
    }

    #[test]
    fn a_removal_by_a_device_the_creator_did_not_approve_is_ignored() {
        let index: Index = merged(&[
            entry(2, 1, 10, file(1, "by two.txt", None)),
            entry(
                3,
                1,
                20,
                Op::DeviceRemove {
                    device: device(2),
                    last_seq: 1,
                },
            ),
            entry(2, 2, 30, file(2, "later by two.txt", None)),
        ]);
        assert!(node(&index, 1).is_ok());
        assert!(node(&index, 2).is_ok());
    }

    #[test]
    fn the_creator_cuts_a_stolen_device_at_its_last_kept_entry() {
        let index: Index = merged(&[
            entry(3, 1, 10, file(1, "before the theft.txt", None)),
            entry(3, 2, 20, file(2, "by the thief.txt", None)),
            entry(
                1,
                1,
                30,
                Op::DeviceRemove {
                    device: device(3),
                    last_seq: 2,
                },
            ),
        ]);
        assert!(node(&index, 1).is_ok());
        assert!(node(&index, 2).is_err());
    }

    /// The name item 1 ends with when device 2 renames it at `future` and device 3 at 20, on a
    /// device whose wall clock reads `now`.
    fn renamed_from(future: u64, now: u64) -> String {
        let index: Index = merged_at(
            &[
                entry(2, 1, 10, folder(1, "Start", None)),
                entry(2, 2, future, rename(1, "From the future")),
                entry(3, 1, 20, rename(1, "From now")),
            ],
            now,
        );
        node(&index, 1).map_or_else(|_| String::new(), |found| found.name.clone())
    }

    #[test]
    fn a_change_dated_too_far_ahead_wins_no_conflict_and_one_at_the_limit_does() {
        let now: u64 = 1_000;
        let limit: u64 = now + crate::oplog::MAX_DRIFT_MILLIS;
        let names: [String; 2] = [limit + 1, limit].map(|future| renamed_from(future, now));
        assert_eq!(names, ["From now", "From the future"]);
    }

    #[test]
    fn a_change_dated_too_far_ahead_still_applies_where_nothing_else_changed_it() {
        let index: Index = merged_at(
            &[
                entry(2, 1, 10, folder(1, "Start", None)),
                entry(2, 2, 1_000_000_000, rename(1, "From the future")),
            ],
            1_000,
        );
        assert_eq!(
            node(&index, 1).map(|found| found.name.as_str()),
            Ok("From the future")
        );
    }

    const TWO_HOURS: u64 = 2 * 60 * 60 * 1000;

    #[test]
    fn edits_made_before_and_after_the_wall_clock_went_back_two_hours_all_remain() {
        let ahead: u64 = NOW + TWO_HOURS;
        let index: Index = merged(&[
            entry(2, 1, ahead, folder(1, "Before the jump", None)),
            entry(2, 2, ahead + 1, folder(2, "Renamed before", None)),
            // Back at NOW on the wall, the device still stamps after its own latest stamp.
            entry(2, 3, ahead + 2, rename(2, "Renamed after")),
            entry(2, 4, ahead + 3, folder(3, "After the jump", None)),
        ]);
        let names: Vec<&str> = [1, 2, 3]
            .map(|number| node(&index, number).map_or("", |found| found.name.as_str()))
            .to_vec();
        assert_eq!(
            names,
            ["Before the jump", "Renamed after", "After the jump"]
        );
    }

    #[test]
    fn a_vault_created_with_a_clock_a_day_ahead_opens_with_every_item_once_it_is_corrected() {
        const DAY: u64 = 24 * 60 * 60 * 1000;
        let index: Index = merge(
            &origin(),
            &[
                opening(1, NOW + DAY, Op::Genesis { vault: VAULT }),
                entry(1, 1, NOW + DAY + 1, folder(1, "Photos", None)),
                entry(1, 2, NOW + DAY + 2, file(2, "notes.txt", Some(1))),
            ],
            NOW,
        );
        assert!(node(&index, 1).is_ok());
        assert_eq!(
            node(&index, 2).map(|found| found.parent.clone()),
            Ok(Some(id(1)))
        );
    }

    #[test]
    fn approvals_and_device_names_change_no_item_whatever_their_date() {
        let kept: Entry = entry(2, 1, 10, folder(1, "Photos", None));
        let with_devices: [Entry; 4] = [
            kept.clone(),
            entry(
                1,
                1,
                5,
                Op::DeviceAdd {
                    device: device(2),
                    name: None,
                },
            ),
            entry(
                1,
                2,
                u64::MAX,
                Op::DeviceAdd {
                    device: device(3),
                    name: None,
                },
            ),
            entry(
                2,
                2,
                u64::MAX,
                Op::DeviceName {
                    name: "Laptop".to_owned(),
                },
            ),
        ];
        assert_eq!(merged(&with_devices), merged(&[kept]));
    }

    #[test]
    fn a_removal_of_the_creator_is_ignored() {
        let remove: Op = Op::DeviceRemove {
            device: device(1),
            last_seq: 1,
        };
        let index: Index = merged(&[
            entry(2, 1, 10, remove),
            entry(1, 1, 20, file(1, "by the creator.txt", None)),
        ]);
        assert!(node(&index, 1).is_ok());
    }

    fn arbitrary_place() -> impl Strategy<Value = Place> {
        let id_or_root: proptest::option::OptionStrategy<std::ops::Range<u8>> =
            proptest::option::of(0..IDS);
        prop_oneof![
            id_or_root.clone().prop_map(|parent| Place::Folder {
                parent: parent.map(id)
            }),
            (0..50_u64, id_or_root).prop_map(|(at, from)| Place::Trash {
                at,
                from_parent: from.map(id)
            }),
        ]
    }

    fn arbitrary_op() -> impl Strategy<Value = Op> {
        let name = proptest::sample::select(NAMES.to_vec()).prop_map(str::to_owned);
        prop_oneof![
            (0..IDS, name.clone(), arbitrary_place(), any::<bool>()).prop_map(
                |(number, name, place, is_folder)| {
                    let kind: NodeKind = if is_folder {
                        NodeKind::Folder
                    } else {
                        text_file()
                    };
                    create(number, &name, place, kind)
                }
            ),
            (0..IDS, name).prop_map(|(number, name)| Op::Rename {
                id: id(number),
                name
            }),
            (0..IDS, arbitrary_place()).prop_map(|(number, place)| Op::Place {
                id: id(number),
                place
            }),
            proptest::collection::vec(0..IDS, 1..3).prop_map(|ids| Op::Purge {
                ids: ids.into_iter().map(id).collect()
            }),
        ]
    }

    fn arbitrary_entries() -> impl Strategy<Value = Vec<Entry>> {
        proptest::collection::vec((1..4_u8, 1..30_u64, 0..20_u64, arbitrary_op()), 0..40).prop_map(
            |parts| {
                parts
                    .into_iter()
                    .map(|(from, seq, millis, op)| entry(from, seq, millis, op))
                    .collect()
            },
        )
    }

    /// Every folder exists and is a folder, no loop, no purged item, and names differ by more
    /// than case among the items of one folder outside the Trash.
    fn assert_whole(index: &Index) -> Result<(), TestCaseError> {
        let nodes: Vec<&Node> = index.nodes().collect();
        let mut names: BTreeSet<(Option<NodeId>, String)> = BTreeSet::new();
        for node in &nodes {
            prop_assert!(!index.is_purged(&node.id));
            if let Some(parent) = &node.parent {
                prop_assert!(matches!(
                    index.get(parent).map(|parent| &parent.kind),
                    Ok(NodeKind::Folder)
                ));
            }
            if node.trashed.is_none() {
                prop_assert!(names.insert((node.parent.clone(), name_key(&node.name))));
            }
            let mut current: Option<NodeId> = node.parent.clone();
            for _ in 0..=nodes.len() {
                current = current.and_then(|parent| {
                    index
                        .get(&parent)
                        .ok()
                        .and_then(|parent| parent.parent.clone())
                });
            }
            prop_assert!(current.is_none(), "a loop of folders holds {:?}", node.id);
        }
        Ok(())
    }

    proptest! {
        #[test]
        fn merge_gives_one_index_whatever_the_order((entries, shuffled) in arbitrary_entries().prop_flat_map(|entries| (Just(entries.clone()), Just(entries).prop_shuffle()))) {
            prop_assert_eq!(merged(&entries), merged(&shuffled));
        }

        #[test]
        fn merge_ignores_entries_received_twice(entries in arbitrary_entries(), repeated in 0..40_usize) {
            let mut twice: Vec<Entry> = entries.clone();
            twice.extend(entries.iter().take(repeated).cloned());
            prop_assert_eq!(merged(&entries), merged(&twice));
        }

        #[test]
        fn merge_always_gives_a_whole_tree(entries in arbitrary_entries()) {
            assert_whole(&merged(&entries))?;
        }
    }
}
