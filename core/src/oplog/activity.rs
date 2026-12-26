//! What people did in a shared folder, newest first, as the entries that count tell it.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::{DeviceId, Entry, MAX_DRIFT_MILLIS, Op, Origin, Place, Stamp, roster};
use crate::index::NodeId;

/// Deeds of one kind by one person this close together are told as one.
const TOGETHER_MILLIS: u64 = 60_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Added,
    Renamed,
    Moved,
    Trashed,
    PutBack,
    Deleted,
    LetIn,
    ChangedRole,
    Removed,
    NamedFolder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Subject {
    /// The name of an item, or of the folder.
    Named(String),
    Person(DeviceId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub device: DeviceId,
    pub action: Action,
    /// The first of the `count` things the action was done to.
    pub subject: Subject,
    pub count: usize,
    /// Milliseconds since the epoch, by the clock of the device; never later than now.
    pub at: u64,
}

impl Event {
    fn goes_on_with(&self, next: &Self) -> bool {
        self.device == next.device
            && self.action == next.action
            && self.action != Action::NamedFolder
            && matches!(next.subject, Subject::Named(_))
            && next.at.saturating_sub(self.at) <= TOGETHER_MILLIS
    }
}

/// What the entries told so far leave to know for the next ones.
#[derive(Default)]
struct Teller<'a> {
    names: BTreeMap<&'a NodeId, &'a str>,
    trashed: BTreeSet<&'a NodeId>,
    let_in: BTreeSet<&'a DeviceId>,
}

impl<'a> Teller<'a> {
    fn name_of(&self, id: &NodeId) -> Subject {
        Subject::Named((*self.names.get(id).unwrap_or(&"")).to_owned())
    }

    /// What `op` did, to what, and to how many; `None` for what nobody needs to be told.
    fn tell(&mut self, op: &'a Op) -> Option<(Action, Subject, usize)> {
        let (action, subject): (Action, Subject) = match op {
            Op::Create { id, name, .. } => {
                self.names.insert(id, name);
                (Action::Added, Subject::Named(name.clone()))
            }
            Op::Rename { id, name } => {
                self.names.insert(id, name);
                (Action::Renamed, Subject::Named(name.clone()))
            }
            Op::Place { id, place } => (self.placed(id, place), self.name_of(id)),
            Op::Purge { ids } => {
                return Some((Action::Deleted, self.name_of(ids.first()?), ids.len()));
            }
            Op::Grant { device, .. } => {
                let action: Action = if self.let_in.insert(device) {
                    Action::LetIn
                } else {
                    Action::ChangedRole
                };
                (action, Subject::Person(device.clone()))
            }
            Op::DeviceRemove { device, .. } => (Action::Removed, Subject::Person(device.clone())),
            Op::FolderName { name } => (Action::NamedFolder, Subject::Named(name.clone())),
            Op::Genesis { .. }
            | Op::DeviceJoin
            | Op::DeviceAdd { .. }
            | Op::DeviceName { .. }
            | Op::KeyChange { .. } => return None,
        };
        Some((action, subject, 1))
    }

    fn placed(&mut self, id: &'a NodeId, place: &Place) -> Action {
        match place {
            Place::Trash { .. } => {
                self.trashed.insert(id);
                Action::Trashed
            }
            Place::Folder { .. } if self.trashed.remove(id) => Action::PutBack,
            Place::Folder { .. } => Action::Moved,
        }
    }
}

/// A device whose clock is set ahead does not put its deeds above the others: as in `merge`, they
/// come before all others until the clock reaches them.
fn order(entry: &Entry, now: u64) -> (bool, Stamp<'_>, u64) {
    let in_reach: bool = entry.hlc.millis <= now.saturating_add(MAX_DRIFT_MILLIS);
    (in_reach, entry.stamp(), entry.seq)
}

/// The last `most` of `events`, newest first. When there are more, the last `most_each` of every
/// person go first, so that no one hides what the others did.
fn latest(events: Vec<Event>, most: usize, most_each: usize) -> Vec<Event> {
    let mut told: BTreeMap<DeviceId, usize> = BTreeMap::new();
    let mut ranked: Vec<(bool, usize, Event)> = events
        .into_iter()
        .rev()
        .enumerate()
        .map(|(age, event)| {
            let count: &mut usize = told.entry(event.device.clone()).or_default();
            *count += 1;
            (*count > most_each, age, event)
        })
        .collect();
    ranked.sort_by_key(|(is_beyond, age, _)| (*is_beyond, *age));
    ranked.truncate(most);
    ranked.sort_by_key(|(_, age, _)| *age);
    ranked.into_iter().map(|(_, _, event)| event).collect()
}

/// The last `most` things done in the shared folder `origin` describes, newest first.
#[must_use]
pub fn activity(origin: &Origin, entries: &[Entry], now: u64, most: usize) -> Vec<Event> {
    let mut ordered: Vec<&Entry> = entries.iter().collect();
    ordered.sort_by(|left, right| order(left, now).cmp(&order(right, now)));
    let mut teller: Teller<'_> = Teller::default();
    let mut events: Vec<Event> = Vec::new();
    for entry in roster::counted(origin, &ordered) {
        let Some((action, subject, count)) = teller.tell(&entry.op) else {
            continue;
        };
        let next: Event = Event {
            device: entry.device.clone(),
            action,
            subject,
            count,
            at: entry.hlc.millis.min(now),
        };
        match events.last_mut() {
            Some(last) if last.goes_on_with(&next) => last.count += count,
            _ => events.push(next),
        }
    }
    latest(events, most, most.div_ceil(4))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::NodeKind;
    use crate::oplog::{Hlc, Role, VaultId};
    use crate::testing::TestResult;

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

    const NOW: u64 = 10_000_000;

    fn device(letter: &str) -> Fallible<DeviceId> {
        Ok(DeviceId::try_from(letter.repeat(64))?)
    }

    /// The log of `letter`: each op with the second it was written at.
    fn log(letter: &str, ops: Vec<(u64, Op)>) -> Fallible<Vec<Entry>> {
        let device: DeviceId = device(letter)?;
        Ok(ops
            .into_iter()
            .zip(1_u64..)
            .map(|((second, op), seq)| Entry {
                device: device.clone(),
                seq,
                hlc: Hlc {
                    millis: second * 1000,
                    counter: 0,
                },
                op,
            })
            .collect())
    }

    fn origin() -> Fallible<Origin> {
        Ok(Origin {
            vault: VaultId::try_from("01".repeat(32))?,
            genesis: device("a")?,
            is_shared: true,
        })
    }

    fn folder(id: &NodeId, name: &str) -> Op {
        Op::Create {
            id: id.clone(),
            name: name.to_owned(),
            place: Place::Folder { parent: None },
            modified: 0,
            kind: NodeKind::Folder,
        }
    }

    fn grant(role: Role, turn: u64) -> Fallible<Op> {
        Ok(Op::Grant {
            device: device("b")?,
            role,
            after_seq: 0,
            turn,
        })
    }

    fn told(ops: Vec<(u64, Op)>, most: usize) -> Fallible<Vec<(Action, Subject, usize)>> {
        let origin: Origin = origin()?;
        let vault: VaultId = origin.vault;
        let entries: Vec<Entry> = log("a", [vec![(0, Op::Genesis { vault })], ops].concat())?;
        Ok(activity(&origin, &entries, NOW, most)
            .into_iter()
            .map(|event| (event.action, event.subject, event.count))
            .collect())
    }

    fn named(name: &str) -> Subject {
        Subject::Named(name.to_owned())
    }

    #[test]
    fn a_clock_set_ahead_or_many_deeds_do_not_hide_those_of_the_others() -> TestResult {
        let origin: Origin = origin()?;
        let vault: VaultId = origin.vault;
        let far: u64 = 9_000_000_000;
        let renames: Vec<(u64, Op)> = (0..50)
            .map(|number| {
                let name: String = format!("Name {number}");
                (far + 1000 * number, Op::FolderName { name })
            })
            .collect();
        let first: DeviceId = device("a")?;
        let id: NodeId = NodeId::generate_for(first.as_str())?;
        let owner: Op = grant(Role::Owner, 1)?;
        let genesis: Op = Op::Genesis { vault };
        let entries: Vec<Entry> = [
            log(
                "a",
                vec![(0, genesis), (1, owner), (900, folder(&id, "Mine"))],
            )?,
            log("b", [vec![(2, Op::DeviceJoin)], renames].concat())?,
        ]
        .concat();
        let events: Vec<Event> = activity(&origin, &entries, NOW, 8);
        assert_eq!(events.len(), 8);
        assert_eq!(events[0].subject, named("Mine"));
        assert!(events[1..].iter().any(|event| event.device == first));
        Ok(())
    }

    #[test]
    fn what_was_done_is_told_newest_first_and_close_deeds_as_one() -> TestResult {
        let owner: DeviceId = device("a")?;
        let ids: Vec<NodeId> = (0..3)
            .map(|_| NodeId::generate_for(owner.as_str()))
            .collect::<Result<_, _>>()?;
        let (id, place): (NodeId, Place) = (ids[0].clone(), Place::Folder { parent: None });
        let trash: Place = Place::Trash {
            at: 1,
            from_parent: None,
        };
        let ops: Vec<(u64, Op)> = vec![
            (1, folder(&ids[0], "One")),
            (2, folder(&ids[1], "Two")),
            (500, folder(&ids[2], "Three")),
            (
                600,
                Op::Rename {
                    id: id.clone(),
                    name: "First".to_owned(),
                },
            ),
            (
                601,
                Op::Place {
                    id: id.clone(),
                    place: trash,
                },
            ),
            (
                602,
                Op::Place {
                    id: id.clone(),
                    place: place.clone(),
                },
            ),
            (603, Op::Place { id, place }),
            (604, Op::Purge { ids }),
        ];
        assert_eq!(
            told(ops.clone(), 10)?,
            [
                (Action::Deleted, named("First"), 3),
                (Action::Moved, named("First"), 1),
                (Action::PutBack, named("First"), 1),
                (Action::Trashed, named("First"), 1),
                (Action::Renamed, named("First"), 1),
                (Action::Added, named("Three"), 1),
                (Action::Added, named("One"), 2),
            ]
        );
        assert_eq!(told(ops, 2)?.len(), 2);
        Ok(())
    }

    #[test]
    fn letting_someone_in_is_told_apart_from_a_new_role() -> TestResult {
        let removal: Op = Op::DeviceRemove {
            device: device("b")?,
            last_seq: 0,
        };
        let ops: Vec<(u64, Op)> = vec![
            (1, grant(Role::Viewer, 1)?),
            (2, grant(Role::Editor, 2)?),
            (3, removal),
        ];
        let actions: Vec<Action> = told(ops, 10)?.into_iter().map(|(told, ..)| told).collect();
        assert_eq!(
            actions,
            [Action::Removed, Action::ChangedRole, Action::LetIn]
        );
        Ok(())
    }

    #[test]
    fn what_does_not_count_is_not_told_and_no_deed_is_in_the_future() -> TestResult {
        let origin: Origin = origin()?;
        let (vault, stranger): (VaultId, DeviceId) = (origin.vault, device("b")?);
        let naming: Op = Op::FolderName {
            name: "Trip".to_owned(),
        };
        let mut entries: Vec<Entry> = log("a", vec![(0, Op::Genesis { vault }), (NOW, naming)])?;
        let id: NodeId = NodeId::generate_for(stranger.as_str())?;
        entries.extend(log(
            "b",
            vec![(1, Op::DeviceJoin), (2, folder(&id, "Spam"))],
        )?);
        let events: Vec<Event> = activity(&origin, &entries, NOW, 10);
        assert_eq!(events.len(), 1);
        assert_eq!((events[0].action, events[0].at), (Action::NamedFolder, NOW));
        Ok(())
    }
}
