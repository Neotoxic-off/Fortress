//! Turns one change of the index into the log ops that state it, so every way the vault changes
//! its index is logged the same way: the ops replayed after what came before give that index.

use std::collections::BTreeSet;

use super::{MAX_PURGE_IDS, Op, Place};
use crate::index::{Index, IndexError, Node, NodeId};

/// A file's kind or modified date changed, which no op can state: they are set once, at creation.
#[derive(Debug, PartialEq, Eq)]
pub struct ImmutableChange(pub NodeId);

impl std::fmt::Display for ImmutableChange {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "item {} changed what is fixed at its creation",
            self.0.as_str()
        )
    }
}

impl std::error::Error for ImmutableChange {}

/// The ops that take the log from `old` to `new`: new items, then names, then places, then
/// deletions for good. An item gone without a tombstone, as an unfinished import leaves it, is
/// purged too: the log cannot forget an item, only delete it.
pub fn diff(old: &Index, new: &Index) -> Result<Vec<Op>, ImmutableChange> {
    let mut created: Vec<Op> = Vec::new();
    let mut renamed: Vec<Op> = Vec::new();
    let mut placed: Vec<Op> = Vec::new();
    for node in new.nodes() {
        let Ok(before): Result<&Node, IndexError> = old.get(&node.id) else {
            created.push(Op::Create {
                id: node.id.clone(),
                name: node.name.clone(),
                place: place_of(node),
                modified: node.modified,
                kind: node.kind.clone(),
            });
            continue;
        };
        if before.kind != node.kind || before.modified != node.modified {
            return Err(ImmutableChange(node.id.clone()));
        }
        if before.name != node.name {
            renamed.push(Op::Rename {
                id: node.id.clone(),
                name: node.name.clone(),
            });
        }
        let place: Place = place_of(node);
        if place_of(before) != place {
            placed.push(Op::Place {
                id: node.id.clone(),
                place,
            });
        }
    }
    let mut ops: Vec<Op> = created;
    ops.append(&mut renamed);
    ops.append(&mut placed);
    ops.extend(purges(old, new));
    Ok(ops)
}

/// Where an item is, as the log states it.
fn place_of(node: &Node) -> Place {
    match &node.trashed {
        Some(trashed) => Place::Trash {
            at: trashed.at,
            from_parent: trashed.from_parent.clone(),
        },
        None => Place::Folder {
            parent: node.parent.clone(),
        },
    }
}

/// Items gone from the index and tombstones it gained, split so no op names too many.
fn purges(old: &Index, new: &Index) -> Vec<Op> {
    let gone = old
        .nodes()
        .map(|node| &node.id)
        .filter(|id| new.get(id).is_err());
    let buried = new.purged().filter(|id| !old.is_purged(id));
    let ids: Vec<NodeId> = gone
        .chain(buried)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .cloned()
        .collect();
    ids.chunks(MAX_PURGE_IDS)
        .map(|chunk| Op::Purge {
            ids: chunk.to_vec(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::index::NodeKind;
    use crate::oplog::{DeviceId, Entry, Hlc, Origin, VaultId, merge};
    use crate::testing::TestResult;

    fn id(number: u64) -> NodeId {
        NodeId::try_from(format!("{number:032x}")).unwrap_or_else(|_| unreachable!())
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

    const VAULT: VaultId = VaultId([7; 32]);

    /// Logs each step as the device that made the vault would: a clock tick per op.
    #[derive(Default)]
    struct Log {
        entries: Vec<Entry>,
        clock: Hlc,
    }

    impl Log {
        fn push(&mut self, op: Op) -> Result<(), Box<dyn std::error::Error>> {
            self.clock = self.clock.tick(0)?;
            self.entries.push(Entry {
                device: DeviceId::try_from("a".repeat(64))?,
                seq: self.entries.len() as u64 + 1,
                hlc: self.clock,
                op,
            });
            Ok(())
        }

        fn record(&mut self, old: &Index, new: &Index) -> Result<(), Box<dyn std::error::Error>> {
            diff(old, new)?.into_iter().try_for_each(|op| self.push(op))
        }
    }

    #[test]
    fn diff_of_an_unchanged_index_is_empty() -> TestResult {
        let mut index: Index = Index::default();
        index.create_folder(id(1), None, "A", 1)?;
        assert_eq!(diff(&index, &index.clone())?, Vec::new());
        Ok(())
    }

    #[test]
    fn diff_states_a_new_item_then_its_rename_and_move() -> TestResult {
        let mut before: Index = Index::default();
        before.create_folder(id(1), None, "A", 1)?;
        let mut after: Index = before.clone();
        after.add_file(id(2), None, "new.txt", text_file(), 2)?;
        after.rename(&id(1), "B")?;
        let mut moved: Index = after.clone();
        moved.move_node(&id(2), Some(&id(1)))?;
        let kinds: Vec<&str> = diff(&before, &after)?
            .iter()
            .chain(diff(&after, &moved)?.iter())
            .map(|op| match op {
                Op::Create { .. } => "create",
                Op::Rename { .. } => "rename",
                Op::Place { .. } => "place",
                Op::Purge { .. } => "purge",
                Op::Genesis { .. }
                | Op::DeviceJoin
                | Op::DeviceAdd { .. }
                | Op::DeviceName { .. }
                | Op::DeviceRemove { .. }
                | Op::Grant { .. }
                | Op::KeyChange { .. }
                | Op::FolderName { .. } => "roster",
            })
            .collect();
        assert_eq!(kinds, ["create", "rename", "place"]);
        Ok(())
    }

    #[test]
    fn diff_purges_a_folder_with_everything_inside_it() -> TestResult {
        let mut before: Index = Index::default();
        before.create_folder(id(1), None, "A", 1)?;
        before.add_file(id(2), Some(&id(1)), "in.txt", text_file(), 1)?;
        before.trash(&[id(1)], 5)?;
        let mut after: Index = before.clone();
        after.purge(&[id(1)])?;
        assert_eq!(
            diff(&before, &after)?,
            [Op::Purge {
                ids: vec![id(1), id(2)]
            }]
        );
        Ok(())
    }

    #[test]
    fn diff_purges_an_item_unlisted_without_a_tombstone() -> TestResult {
        let mut before: Index = Index::default();
        before.add_file(id(1), None, "staged.txt", text_file(), 1)?;
        let mut after: Index = before.clone();
        after.unlist(&[id(1)])?;
        assert_eq!(diff(&before, &after)?, [Op::Purge { ids: vec![id(1)] }]);
        Ok(())
    }

    #[test]
    fn diff_splits_a_large_purge() -> TestResult {
        let mut before: Index = Index::default();
        for number in 0..=u64::try_from(MAX_PURGE_IDS)? {
            before.add_file(id(number), None, &format!("{number}.txt"), text_file(), 1)?;
        }
        let sizes: Vec<usize> = diff(&before, &Index::default())?
            .iter()
            .map(|op| match op {
                Op::Purge { ids } => ids.len(),
                _ => 0,
            })
            .collect();
        assert_eq!(sizes, [MAX_PURGE_IDS, 1]);
        Ok(())
    }

    #[test]
    fn diff_refuses_a_changed_kind() -> TestResult {
        let mut before: Index = Index::default();
        before.add_file(id(1), None, "a.txt", text_file(), 1)?;
        let mut after: Index = Index::default();
        after.create_folder(id(1), None, "a.txt", 1)?;
        assert_eq!(diff(&before, &after), Err(ImmutableChange(id(1))));
        Ok(())
    }

    #[derive(Clone, Debug)]
    enum Action {
        Folder(usize, usize),
        File(usize, usize),
        Rename(usize, usize),
        Move(usize, usize),
        Trash(usize),
        Restore(usize),
        Purge(usize),
        Unlist(usize),
    }

    const NAMES: [&str; 3] = ["a", "A", "b.txt"];

    fn arbitrary_action() -> impl Strategy<Value = Action> {
        let pick: std::ops::Range<usize> = 0..16_usize;
        prop_oneof![
            (pick.clone(), 0..NAMES.len()).prop_map(|(at, name)| Action::Folder(at, name)),
            (pick.clone(), 0..NAMES.len()).prop_map(|(at, name)| Action::File(at, name)),
            (pick.clone(), 0..NAMES.len()).prop_map(|(at, name)| Action::Rename(at, name)),
            (pick.clone(), pick.clone()).prop_map(|(at, to)| Action::Move(at, to)),
            pick.clone().prop_map(Action::Trash),
            pick.clone().prop_map(Action::Restore),
            pick.clone().prop_map(Action::Purge),
            pick.prop_map(Action::Unlist),
        ]
    }

    /// Applies `action` to `index` the way the vault would; refused actions change nothing.
    fn apply(index: &mut Index, action: &Action, fresh: u64) {
        let ids: Vec<NodeId> = index.nodes().map(|node| node.id.clone()).collect();
        let pick = |at: usize| ids.get(at % ids.len().max(1)).cloned();
        let parent = |at: usize| pick(at).filter(|_| !at.is_multiple_of(3));
        let outcome: Result<(), IndexError> = match action {
            Action::Folder(at, name) => index
                .create_folder(id(fresh), parent(*at).as_ref(), NAMES[*name], fresh)
                .map(drop),
            Action::File(at, name) => index
                .add_file(
                    id(fresh),
                    parent(*at).as_ref(),
                    NAMES[*name],
                    text_file(),
                    fresh,
                )
                .map(drop),
            Action::Rename(at, name) => pick(*at).map_or(Ok(()), |target| {
                index.rename(&target, NAMES[*name]).map(drop)
            }),
            Action::Move(at, to) => pick(*at).map_or(Ok(()), |target| {
                index.move_node(&target, parent(*to).as_ref())
            }),
            Action::Trash(at) => pick(*at).map_or(Ok(()), |target| index.trash(&[target], fresh)),
            Action::Restore(at) => pick(*at).map_or(Ok(()), |target| index.restore(&[target])),
            Action::Purge(at) => {
                pick(*at).map_or(Ok(()), |target| index.purge(&[target]).map(drop))
            }
            Action::Unlist(at) => pick(*at).map_or(Ok(()), |target| index.unlist(&[target])),
        };
        drop(outcome);
    }

    proptest! {
        #[test]
        fn merging_the_logged_diffs_gives_back_the_index(actions in proptest::collection::vec(arbitrary_action(), 0..40)) {
            let mut index: Index = Index::default();
            let mut log: Log = Log::default();
            log.push(Op::Genesis { vault: VAULT }).map_err(|error| TestCaseError::fail(error.to_string()))?;
            for (step, action) in (1_u64..).zip(&actions) {
                let mut next: Index = index.clone();
                apply(&mut next, action, step);
                log.record(&index, &next).map_err(|error| TestCaseError::fail(error.to_string()))?;
                index = next;
            }
            let origin: Origin = Origin {
                vault: VAULT,
                genesis: DeviceId::try_from("a".repeat(64)).map_err(|error| TestCaseError::fail(error.to_string()))?,
                is_shared: false,
            };
            let merged: Index = merge(&origin, &log.entries, u64::MAX);
            let nodes: Vec<&Node> = index.nodes().collect();
            prop_assert_eq!(merged.nodes().collect::<Vec<_>>(), nodes);
            prop_assert!(index.purged().all(|id| merged.is_purged(id)));
        }
    }
}
