//! Who may do what in a shared folder. Its people do not all trust each other, so nothing a log
//! says counts unless its author held the role for it. Every device works this out alone, from
//! the signed entries, and all get the same answer whatever order they arrived in.
//!
//! The device that made the folder is its first owner, for good. It alone names or takes back
//! other owners. Every owner lets people in, changes or ends the role of those who are not owners,
//! deletes for good and gives the folder a new key.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{DeviceId, Entry, Op, Origin, Stamp, roster};
use crate::index::NodeKind;

/// From the least to the most a person may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Role {
    Viewer,
    Editor,
    Owner,
}

/// From its entry numbered `after_seq` + 1 on, a device has `role`.
#[derive(Clone, Copy)]
struct Shift<'a> {
    after_seq: u64,
    role: Role,
    rank: Rank<'a>,
}

/// Which change of one role or key wins: the highest turn, as a clock set ahead must not make one
/// win for ever, then that of the first owner, then the latest.
pub(super) type Rank<'a> = (u64, bool, Stamp<'a>, u64);

pub struct Members<'a> {
    origin: &'a Origin,
    /// The devices whose log opens as it must.
    opened: BTreeSet<&'a DeviceId>,
    shifts: BTreeMap<&'a DeviceId, Vec<Shift<'a>>>,
    /// See `turns_taken`.
    turns: u64,
    /// The last entry that counts of each removed device.
    cuts: BTreeMap<&'a DeviceId, u64>,
}

/// The role `entry` gives, when it is a grant.
fn granted(entry: &Entry) -> Option<Role> {
    match entry.op {
        Op::Grant { role, .. } => Some(role),
        _ => None,
    }
}

/// The device whose place in the folder `entry` changes.
fn subject(entry: &Entry) -> Option<&DeviceId> {
    match &entry.op {
        Op::Grant { device, .. } | Op::DeviceRemove { device, .. } => Some(device),
        _ => None,
    }
}

fn turn_of(entry: &Entry) -> Option<u64> {
    match entry.op {
        Op::Grant { turn, .. } | Op::KeyChange { turn, .. } => Some(turn),
        _ => None,
    }
}

/// How many turns the owners took. Each is the one after the highest its author saw, so one above
/// this was made up, to win for ever. What an owner writes once removed is not counted: it would
/// bring such a turn within reach.
fn turns_taken(origin: &Origin, entries: &[&Entry]) -> u64 {
    let mut owners: BTreeMap<&DeviceId, u64> = BTreeMap::from([(&origin.genesis, u64::MAX)]);
    let by_first = || {
        entries
            .iter()
            .filter(|entry| entry.device == origin.genesis)
            .filter_map(|entry| Some((entry, subject(entry)?)))
            .filter(|(_, device)| **device != origin.genesis)
    };
    for (_, device) in by_first().filter(|(entry, _)| granted(entry) == Some(Role::Owner)) {
        owners.insert(device, u64::MAX);
    }
    for (entry, device) in by_first() {
        if let (Op::DeviceRemove { last_seq, .. }, Some(last)) = (&entry.op, owners.get_mut(device))
        {
            *last = (*last).min(*last_seq);
        }
    }
    entries
        .iter()
        .filter(|entry| turn_of(entry).is_some())
        .filter(|entry| {
            owners
                .get(&entry.device)
                .is_some_and(|last| entry.seq <= *last)
        })
        .count() as u64
}

impl<'a> Members<'a> {
    /// The members of the shared folder `origin` describes, whatever the order of `entries`.
    #[must_use]
    pub fn of(origin: &'a Origin, entries: &[&'a Entry]) -> Self {
        let mut ordered: Vec<&Entry> = entries.to_vec();
        ordered.sort_by_key(|entry| (entry.stamp(), entry.seq));
        let mut members: Self = Self {
            origin,
            opened: roster::members(origin, &ordered),
            shifts: BTreeMap::new(),
            turns: turns_taken(origin, &ordered),
            cuts: BTreeMap::new(),
        };
        if !members.opened.contains(&origin.genesis) {
            return members;
        }
        let (by_first, by_others): (Vec<&Entry>, Vec<&Entry>) = ordered
            .into_iter()
            .filter(|entry| subject(entry).is_some_and(|device| *device != origin.genesis))
            .partition(|entry| entry.device == origin.genesis);
        let owners: BTreeSet<&DeviceId> = by_first
            .iter()
            .filter(|entry| granted(entry) == Some(Role::Owner))
            .filter_map(|entry| subject(entry))
            .collect();
        members.apply(&by_first);
        let lawful: Vec<&Entry> = by_others
            .into_iter()
            .filter(|entry| members.role_at(&entry.device, entry.seq) == Some(Role::Owner))
            .filter(|entry| granted(entry) != Some(Role::Owner))
            .filter(|entry| subject(entry).is_some_and(|device| !owners.contains(device)))
            .collect();
        members.apply(&lawful);
        members
    }

    /// The turn `entry` carries, 0 for one that was made up.
    pub(super) fn turn(&self, entry: &Entry) -> u64 {
        turn_of(entry)
            .filter(|turn| *turn <= self.turns)
            .unwrap_or(0)
    }

    pub(super) fn rank(&self, entry: &'a Entry) -> Rank<'a> {
        let by_first: bool = entry.device == self.origin.genesis;
        (self.turn(entry), by_first, entry.stamp(), entry.seq)
    }

    /// True for a device that may ever have changed the items of the folder.
    pub(super) fn has_edited(&self, device: &DeviceId) -> bool {
        *device == self.origin.genesis
            || self
                .shifts
                .get(device)
                .is_some_and(|shifts| shifts.iter().any(|shift| shift.role >= Role::Editor))
    }

    fn apply(&mut self, entries: &[&'a Entry]) {
        for entry in entries {
            let rank: Rank<'a> = self.rank(entry);
            match &entry.op {
                Op::Grant {
                    device,
                    role,
                    after_seq,
                    ..
                } => self.shifts.entry(device).or_default().push(Shift {
                    after_seq: *after_seq,
                    role: *role,
                    rank,
                }),
                Op::DeviceRemove { device, last_seq } => {
                    let last: &mut u64 = self.cuts.entry(device).or_insert(*last_seq);
                    *last = (*last).min(*last_seq);
                }
                _ => {}
            }
        }
        for shifts in self.shifts.values_mut() {
            shifts.sort_by_key(|shift| shift.rank);
        }
    }

    /// What `device` may do with its entry `seq`; `None` when it has no place in the folder.
    fn role_at(&self, device: &DeviceId, seq: u64) -> Option<Role> {
        if self.cuts.get(device).is_some_and(|last| seq > *last) {
            return None;
        }
        if *device == self.origin.genesis {
            return Some(Role::Owner);
        }
        self.shifts
            .get(device)?
            .iter()
            .rfind(|shift| shift.after_seq < seq)
            .map(|shift| shift.role)
    }

    /// What `device` may do from now on.
    #[must_use]
    pub fn role(&self, device: &DeviceId) -> Option<Role> {
        self.role_at(device, u64::MAX)
    }

    /// Whether `entry` changes the folder.
    #[must_use]
    pub fn counts(&self, entry: &Entry) -> bool {
        self.opened.contains(&entry.device)
            && is_own_item(entry)
            && self
                .role_at(&entry.device, entry.seq)
                .is_some_and(|role| allows(role, &entry.op))
    }

    pub(super) const fn cuts(&self) -> &BTreeMap<&'a DeviceId, u64> {
        &self.cuts
    }

    /// Each device that was let in, with its role, `None` once removed.
    pub(super) fn roles(&self) -> impl Iterator<Item = (&'a DeviceId, Option<Role>)> {
        self.shifts
            .keys()
            .map(|device| (*device, self.role(device)))
    }
}

/// False when `entry` gives an item the id of someone else's.
fn is_own_item(entry: &Entry) -> bool {
    match &entry.op {
        Op::Create { id, .. } => id.is_made_by(entry.device.as_str()),
        _ => true,
    }
}

/// Whether one who has `role` may write `op`. A file without its hash is refused: its content
/// could be swapped for another. So is a record, which the user could not see.
#[must_use]
pub fn allows(role: Role, op: &Op) -> bool {
    match op {
        Op::Genesis { .. } | Op::DeviceJoin | Op::DeviceName { .. } => true,
        Op::Create { kind, .. } => role >= Role::Editor && may_be_shared(kind),
        Op::Rename { .. } | Op::Place { .. } => role >= Role::Editor,
        Op::Purge { .. }
        | Op::Grant { .. }
        | Op::DeviceRemove { .. }
        | Op::KeyChange { .. }
        | Op::FolderName { .. } => role == Role::Owner,
        Op::DeviceAdd { .. } => false,
    }
}

fn may_be_shared(kind: &NodeKind) -> bool {
    match kind {
        NodeKind::Folder => true,
        NodeKind::File { hash, .. } => hash.is_some() && !kind.is_record(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{NodeId, RecordKind};
    use crate::oplog::{Hlc, Place, VaultId};
    use crate::testing::TestResult;

    type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

    fn device(letter: &str) -> Fallible<DeviceId> {
        Ok(DeviceId::try_from(letter.repeat(64))?)
    }

    fn entry(letter: &str, seq: u64, op: Op) -> Fallible<Entry> {
        entry_at(letter, seq, seq, op)
    }

    fn entry_at(letter: &str, seq: u64, millis: u64, op: Op) -> Fallible<Entry> {
        Ok(Entry {
            device: device(letter)?,
            seq,
            hlc: Hlc { millis, counter: 0 },
            op,
        })
    }

    fn grant(letter: &str, role: Role, after_seq: u64, turn: u64) -> Fallible<Op> {
        Ok(Op::Grant {
            device: device(letter)?,
            role,
            after_seq,
            turn,
        })
    }

    fn remove(letter: &str, last_seq: u64) -> Fallible<Op> {
        Ok(Op::DeviceRemove {
            device: device(letter)?,
            last_seq,
        })
    }

    fn folder_of(letter: &str) -> Fallible<Op> {
        Ok(Op::Create {
            id: NodeId::generate_for(device(letter)?.as_str())?,
            name: "Folder".to_owned(),
            place: Place::Folder { parent: None },
            modified: 0,
            kind: NodeKind::Folder,
        })
    }

    fn folder() -> Fallible<Op> {
        folder_of("b")
    }

    fn origin() -> Fallible<Origin> {
        Ok(Origin {
            vault: VaultId::try_from("01".repeat(32))?,
            genesis: device("a")?,
            is_shared: true,
        })
    }

    /// The folder "a" made, that "b", "c" and "d" opened a log in; then `more`.
    fn entries(more: Vec<Entry>) -> Fallible<Vec<Entry>> {
        let mut entries: Vec<Entry> = vec![
            entry(
                "a",
                1,
                Op::Genesis {
                    vault: origin()?.vault,
                },
            )?,
            entry("b", 1, Op::DeviceJoin)?,
            entry("c", 1, Op::DeviceJoin)?,
            entry("d", 1, Op::DeviceJoin)?,
        ];
        entries.extend(more);
        Ok(entries)
    }

    /// What `question` finds of the folder, the same with the entries in either order.
    fn ask<T: PartialEq + std::fmt::Debug>(
        entries: &[Entry],
        question: impl Fn(&Members<'_>) -> T,
    ) -> Fallible<T> {
        let origin: Origin = origin()?;
        let forth: Vec<&Entry> = entries.iter().collect();
        let back: Vec<&Entry> = entries.iter().rev().collect();
        let answer: T = question(&Members::of(&origin, &forth));
        assert_eq!(question(&Members::of(&origin, &back)), answer);
        Ok(answer)
    }

    fn roles(entries: &[Entry]) -> Fallible<Vec<Option<Role>>> {
        let devices: Vec<DeviceId> = ["a", "b", "c", "d"]
            .into_iter()
            .map(device)
            .collect::<Result<_, _>>()?;
        ask(entries, |members| {
            devices.iter().map(|device| members.role(device)).collect()
        })
    }

    #[test]
    fn one_who_was_not_let_in_changes_nothing() -> TestResult {
        let change: Entry = entry("b", 2, folder()?)?;
        let listed: Vec<Entry> = entries(vec![change.clone()])?;
        assert_eq!(roles(&listed)?, [Some(Role::Owner), None, None, None]);
        assert!(!ask(&listed, |members| members.counts(&change))?);
        Ok(())
    }

    #[test]
    fn a_second_owner_lets_people_in_and_an_editor_does_not() -> TestResult {
        let listed: Vec<Entry> = entries(vec![
            entry("a", 2, grant("b", Role::Owner, 0, 1)?)?,
            entry("b", 2, grant("c", Role::Editor, 0, 1)?)?,
            entry("c", 2, grant("d", Role::Editor, 0, 1)?)?,
        ])?;
        assert_eq!(
            roles(&listed)?,
            [
                Some(Role::Owner),
                Some(Role::Owner),
                Some(Role::Editor),
                None
            ]
        );
        Ok(())
    }

    #[test]
    fn a_second_owner_cannot_make_owners_or_touch_one() -> TestResult {
        let listed: Vec<Entry> = entries(vec![
            entry("a", 2, grant("b", Role::Owner, 0, 1)?)?,
            entry("a", 3, grant("c", Role::Owner, 0, 1)?)?,
            entry("b", 2, grant("d", Role::Owner, 0, 1)?)?,
            entry("b", 3, remove("c", 0)?)?,
            entry("b", 4, remove("a", 0)?)?,
            entry("b", 5, grant("a", Role::Viewer, 0, 9)?)?,
        ])?;
        assert_eq!(
            roles(&listed)?,
            [
                Some(Role::Owner),
                Some(Role::Owner),
                Some(Role::Owner),
                None
            ]
        );
        Ok(())
    }

    #[test]
    fn the_first_owner_changes_the_role_a_second_one_gave() -> TestResult {
        let listed: Vec<Entry> = entries(vec![
            entry("a", 2, grant("b", Role::Owner, 0, 1)?)?,
            entry("b", 2, grant("c", Role::Editor, 0, 2)?)?,
            entry("a", 3, grant("c", Role::Viewer, 1, 3)?)?,
        ])?;
        assert_eq!(roles(&listed)?[2], Some(Role::Viewer));
        Ok(())
    }

    #[test]
    fn a_made_up_turn_does_not_win_even_once_its_author_is_removed() -> TestResult {
        let mut more: Vec<Entry> = vec![
            entry("a", 2, grant("b", Role::Owner, 0, 1)?)?,
            entry("b", 2, grant("c", Role::Editor, 0, 2)?)?,
            entry("b", 3, grant("c", Role::Editor, 1, 9)?)?,
            entry("a", 3, grant("c", Role::Viewer, 1, 3)?)?,
            entry("a", 4, remove("b", 3)?)?,
        ];
        for seq in 4..20 {
            more.push(entry("b", seq, grant("d", Role::Editor, 0, 1)?)?);
        }
        assert_eq!(roles(&entries(more)?)?[2], Some(Role::Viewer));
        Ok(())
    }

    #[test]
    fn a_new_role_keeps_what_was_done_under_the_former_one() -> TestResult {
        let (before, after): (Entry, Entry) =
            (entry("b", 2, folder()?)?, entry("b", 3, folder()?)?);
        let listed: Vec<Entry> = entries(vec![
            entry("a", 2, grant("b", Role::Editor, 0, 1)?)?,
            before.clone(),
            after.clone(),
            entry("a", 3, grant("b", Role::Viewer, 2, 2)?)?,
        ])?;
        let counted: (bool, bool) = ask(&listed, |members| {
            (members.counts(&before), members.counts(&after))
        })?;
        assert_eq!(counted, (true, false));
        Ok(())
    }

    #[test]
    fn an_item_under_the_id_of_someone_else_does_not_count() -> TestResult {
        let taken: Entry = entry("b", 2, folder_of("c")?)?;
        let listed: Vec<Entry> = entries(vec![
            entry("a", 2, grant("b", Role::Editor, 0, 1)?)?,
            taken.clone(),
        ])?;
        assert!(!ask(&listed, |members| members.counts(&taken))?);
        Ok(())
    }

    #[test]
    fn a_later_turn_wins_over_a_clock_set_ahead() -> TestResult {
        let listed: Vec<Entry> = entries(vec![
            entry_at("a", 2, 9_000_000, grant("b", Role::Editor, 0, 1)?)?,
            entry_at("a", 3, 5, grant("b", Role::Viewer, 0, 2)?)?,
        ])?;
        assert_eq!(roles(&listed)?[1], Some(Role::Viewer));
        Ok(())
    }

    #[test]
    fn a_removed_person_keeps_no_role_and_loses_what_came_after() -> TestResult {
        let (before, after): (Entry, Entry) =
            (entry("b", 2, folder()?)?, entry("b", 3, folder()?)?);
        let listed: Vec<Entry> = entries(vec![
            entry("a", 2, grant("b", Role::Editor, 0, 1)?)?,
            before.clone(),
            after.clone(),
            entry("a", 3, remove("b", 2)?)?,
            entry("a", 4, grant("b", Role::Owner, 0, 7)?)?,
        ])?;
        assert_eq!(roles(&listed)?[1], None);
        let counted: (bool, bool) = ask(&listed, |members| {
            (members.counts(&before), members.counts(&after))
        })?;
        assert_eq!(counted, (true, false));
        Ok(())
    }

    #[test]
    fn an_owner_taken_back_no_longer_lets_people_in() -> TestResult {
        let listed: Vec<Entry> = entries(vec![
            entry("a", 2, grant("b", Role::Owner, 0, 1)?)?,
            entry("a", 3, grant("b", Role::Editor, 1, 2)?)?,
            entry("b", 2, grant("c", Role::Editor, 0, 1)?)?,
        ])?;
        assert_eq!(roles(&listed)?[1..3], [Some(Role::Editor), None]);
        Ok(())
    }

    #[test]
    fn each_role_may_do_its_part_only() -> TestResult {
        let file = |hash: Option<&str>, mime: &str| -> Fallible<Op> {
            Ok(Op::Create {
                id: NodeId::generate()?,
                name: "a".to_owned(),
                place: Place::Folder { parent: None },
                modified: 0,
                kind: NodeKind::File {
                    size: 1,
                    mime: mime.to_owned(),
                    taken: None,
                    hash: hash.map(str::to_owned),
                    zone: None,
                },
            })
        };
        let checks: [(Op, Option<Role>); 7] = [
            (Op::DeviceJoin, Some(Role::Viewer)),
            (folder()?, Some(Role::Editor)),
            (file(Some("00"), "text/plain")?, Some(Role::Editor)),
            (file(None, "text/plain")?, None),
            (file(Some("00"), RecordKind::Login.mime())?, None),
            (Op::Purge { ids: Vec::new() }, Some(Role::Owner)),
            (remove("b", 0)?, Some(Role::Owner)),
        ];
        for (op, least) in checks {
            for role in [Role::Viewer, Role::Editor, Role::Owner] {
                let expected: bool = least.is_some_and(|least| role >= least);
                assert_eq!(allows(role, &op), expected, "{role:?} {op:?}");
            }
        }
        Ok(())
    }
}
