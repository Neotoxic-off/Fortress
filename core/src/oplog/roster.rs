//! Which devices' entries count. A log counts when its first entry opens it as a log must:
//! `Genesis` of the vault in the log of the device the header names as its creator, or
//! `DeviceJoin` in any other. An op that opens a log found later in it makes the log damaged,
//! so none of it counts. The creator and the devices it approved remove a device: their
//! `DeviceRemove` cuts the entries of the device it names after the number it gives. A
//! removal from any other log is ignored, and the creator is never removed. Only the creator
//! approves a device (`DeviceAdd`): that changes nothing in the merge but whose removals count,
//! and tells whose log may travel to the other devices (`Roster`).

use std::collections::{BTreeMap, BTreeSet};

use super::members::{Members, Role};
use super::{DeviceId, Entry, Op, Origin, Stamp};
use crate::index::name_key;

/// Digits of an id that tell two people of the same name apart.
const SHORT_ID: usize = 6;
/// Keys an owner may name, but for the first one: every person holds at most a thousand, so one
/// owner could otherwise leave no room for the key that follows their own removal.
const MOST_KEYS_OF_ONE: usize = 100;

/// What a device is to the vault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// It created the vault, or re-keyed it last.
    Creator,
    /// The creator let it take part.
    Approved,
    /// The creator did not approve it yet.
    Waiting,
    /// The creator, or a device it approved, removed it for good.
    Removed,
}

/// The key a shared folder is written with, as a `KeyChange` chose it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FolderKey {
    name: String,
    without: BTreeSet<DeviceId>,
}

impl FolderKey {
    fn of(op: &Op) -> Option<Self> {
        match op {
            Op::KeyChange { name, without, .. } => Some(Self {
                name: name.clone(),
                without: without.clone(),
            }),
            _ => None,
        }
    }
}

/// Who the devices of a vault are, from the entries of its logs.
pub struct Roster {
    creator: DeviceId,
    approved: BTreeSet<DeviceId>,
    /// Each removed device, with the last of its entries that counts.
    removed: BTreeMap<DeviceId, u64>,
    names: BTreeMap<DeviceId, String>,
    creator_log_whole: bool,
    /// What each person of a shared folder may do; empty in a vault of one person.
    roles: BTreeMap<DeviceId, Role>,
    folder_key: Option<FolderKey>,
    /// The public names of every key the shared folder had.
    key_names: BTreeSet<String>,
    /// The owners whose next key would not count.
    spent: BTreeSet<DeviceId>,
    /// Those who may ever have changed the items of the shared folder.
    editors: BTreeSet<DeviceId>,
    folder_name: Option<String>,
    next_turn: u64,
}

impl Roster {
    /// The devices of the vault `origin` describes, whatever the order of `entries`.
    /// `creator_log_whole` is false when the creator's log is missing or damaged: a removal may
    /// then be lost, so no device counts as approved.
    #[must_use]
    pub fn of(origin: &Origin, entries: &[Entry], creator_log_whole: bool) -> Self {
        let mut ordered: Vec<&Entry> = entries.iter().collect();
        ordered.sort_by_key(|entry| (&entry.device, entry.seq));
        if origin.is_shared {
            return Self::of_shared(origin, &ordered, creator_log_whole);
        }
        let members: BTreeSet<&DeviceId> = members(origin, &ordered);
        let removed: BTreeMap<&DeviceId, u64> = cuts(origin, &ordered, &members);
        let mut approved: BTreeSet<DeviceId> = BTreeSet::new();
        let counted: Vec<&Entry> = counted(origin, &ordered);
        for entry in &counted {
            if let Op::DeviceAdd { device, .. } = &entry.op
                && entry.device == origin.genesis
            {
                approved.insert(device.clone());
            }
        }
        let names: BTreeMap<DeviceId, String> = names_of(origin, &counted, &approved);
        Self {
            creator: origin.genesis.clone(),
            approved,
            removed: removed
                .into_iter()
                .map(|(device, last)| (device.clone(), last))
                .collect(),
            names,
            creator_log_whole,
            roles: BTreeMap::new(),
            folder_key: None,
            key_names: BTreeSet::new(),
            spent: BTreeSet::new(),
            editors: BTreeSet::new(),
            folder_name: None,
            next_turn: 1,
        }
    }

    fn of_shared(origin: &Origin, ordered: &[&Entry], creator_log_whole: bool) -> Self {
        let members: Members<'_> = Members::of(origin, ordered);
        let mut roster: Self = Self {
            creator: origin.genesis.clone(),
            approved: BTreeSet::new(),
            removed: members
                .cuts()
                .iter()
                .map(|(device, last)| ((*device).clone(), *last))
                .collect(),
            names: BTreeMap::new(),
            creator_log_whole,
            roles: BTreeMap::from([(origin.genesis.clone(), Role::Owner)]),
            folder_key: None,
            key_names: BTreeSet::new(),
            spent: BTreeSet::new(),
            editors: BTreeSet::from([origin.genesis.clone()]),
            folder_name: None,
            next_turn: 1,
        };
        for (device, role) in members.roles() {
            if let Some(role) = role {
                roster.approved.insert(device.clone());
                roster.roles.insert(device.clone(), role);
            }
            if members.has_edited(device) {
                roster.editors.insert(device.clone());
            }
        }
        let mut keys_of: BTreeMap<&DeviceId, usize> = BTreeMap::new();
        let mut counted: Vec<&Entry> = ordered
            .iter()
            .copied()
            .filter(|entry| members.counts(entry))
            .filter(|entry| {
                if entry.device == origin.genesis || !matches!(entry.op, Op::KeyChange { .. }) {
                    return true;
                }
                let keys: &mut usize = keys_of.entry(&entry.device).or_default();
                *keys += 1;
                *keys <= MOST_KEYS_OF_ONE
            })
            .collect();
        counted.sort_by_key(|entry| (entry.stamp(), entry.seq));
        roster.spent = keys_of
            .into_iter()
            .filter(|(_, keys)| *keys >= MOST_KEYS_OF_ONE)
            .map(|(device, _)| device.clone())
            .collect();
        for entry in &counted {
            roster.note(entry, members.turn(entry));
        }
        // Not a key a removed person chose: they may hold it.
        roster.folder_key = counted
            .into_iter()
            .filter(|entry| !members.cuts().contains_key(&entry.device))
            .filter_map(|entry| Some((members.rank(entry), FolderKey::of(&entry.op)?)))
            .max_by_key(|(rank, _)| *rank)
            .map(|(_, key)| key);
        roster
    }

    /// Takes what `entry`, which counts and comes after those noted before, says of the folder.
    fn note(&mut self, entry: &Entry, turn: u64) {
        match &entry.op {
            Op::DeviceName { name } => {
                self.names.insert(entry.device.clone(), name.clone());
            }
            Op::FolderName { name } => self.folder_name = Some(name.clone()),
            Op::Grant { .. } => self.pass_turn(turn),
            Op::KeyChange { name, .. } => {
                self.pass_turn(turn);
                self.key_names.insert(name.clone());
            }
            _ => {}
        }
    }

    fn pass_turn(&mut self, turn: u64) {
        self.next_turn = self.next_turn.max(turn.saturating_add(1));
    }

    /// What `device` may do in a shared folder; `None` when it has no place in it, or when the
    /// first owner's log cannot tell.
    #[must_use]
    pub fn role(&self, device: &DeviceId) -> Option<Role> {
        self.roles
            .get(device)
            .copied()
            .filter(|_| self.creator_log_whole)
    }

    /// The public name of the key a shared folder is written with.
    #[must_use]
    pub fn folder_key(&self) -> Option<&str> {
        self.folder_key.as_ref().map(|key| key.name.as_str())
    }

    /// True when an owner named a key of the shared folder `name`.
    #[must_use]
    pub fn names_key(&self, name: &str) -> bool {
        self.key_names.contains(name)
    }

    /// True when `device` named as many keys as it may.
    #[must_use]
    pub fn has_spent_its_keys(&self, device: &DeviceId) -> bool {
        self.spent.contains(device)
    }

    /// True for one who may ever have changed the items of the shared folder.
    #[must_use]
    pub fn has_edited(&self, device: &DeviceId) -> bool {
        self.editors.contains(device)
    }

    /// True when a removed person may hold the key a shared folder is written with: two owners
    /// removed someone at the same time, or a removal stopped before the key changed.
    #[must_use]
    pub fn needs_new_key(&self) -> bool {
        self.removed.keys().any(|device| {
            self.folder_key
                .as_ref()
                .is_none_or(|key| !key.without.contains(device))
        })
    }

    #[must_use]
    pub const fn removed(&self) -> &BTreeMap<DeviceId, u64> {
        &self.removed
    }

    #[must_use]
    pub fn folder_name(&self) -> Option<&str> {
        self.folder_name.as_deref()
    }

    /// The turn that wins over every one so far.
    #[must_use]
    pub const fn next_turn(&self) -> u64 {
        self.next_turn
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

    /// What `device` is called.
    #[must_use]
    pub fn name(&self, device: &DeviceId) -> Option<&str> {
        self.names.get(device).map(String::as_str)
    }

    /// What to show for `device` among people who do not all trust each other: a name that
    /// another one has, or that reads as the user, is told apart by the start of the id.
    #[must_use]
    pub fn told_name(&self, device: &DeviceId) -> Option<String> {
        let name: &str = self.name(device)?;
        let is_taken: bool = self
            .names
            .iter()
            .any(|(other, theirs)| other != device && name_key(theirs) == name_key(name));
        Some(if is_taken || name_key(name.trim()) == "you" {
            format!("{name} ({})", &device.as_str()[..SHORT_ID])
        } else {
            name.to_owned()
        })
    }

    /// The creator and every device it approved or removed; one may come twice.
    pub fn devices(&self) -> impl Iterator<Item = &DeviceId> {
        std::iter::once(&self.creator)
            .chain(&self.approved)
            .chain(self.removed.keys())
    }
}

/// What each device is called: the last name that it, the creator or one of the `approved` devices
/// gave it.
fn names_of(
    origin: &Origin,
    counted: &[&Entry],
    approved: &BTreeSet<DeviceId>,
) -> BTreeMap<DeviceId, String> {
    let mut last: BTreeMap<&DeviceId, (Stamp<'_>, &String)> = BTreeMap::new();
    for entry in counted {
        let (device, name): (&DeviceId, &String) = match &entry.op {
            Op::DeviceName { name } => (&entry.device, name),
            Op::DeviceAdd {
                device,
                name: Some(name),
            } if entry.device == origin.genesis || approved.contains(&entry.device) => {
                (device, name)
            }
            _ => continue,
        };
        let stamp: Stamp<'_> = entry.stamp();
        if last.get(device).is_none_or(|(before, _)| *before <= stamp) {
            last.insert(device, (stamp, name));
        }
    }
    last.into_iter()
        .map(|(device, (_, name))| (device.clone(), name.clone()))
        .collect()
}

/// The entries of `ordered`, sorted as `merge` sorts them, that count in the vault `origin`
/// describes.
pub(super) fn counted<'a>(origin: &Origin, ordered: &[&'a Entry]) -> Vec<&'a Entry> {
    if origin.is_shared {
        let members: Members<'_> = Members::of(origin, ordered);
        return ordered
            .iter()
            .copied()
            .filter(|entry| members.counts(entry))
            .collect();
    }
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
pub(super) fn members<'a>(origin: &Origin, ordered: &[&'a Entry]) -> BTreeSet<&'a DeviceId> {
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

/// The last entry each removed device keeps. The creator, when its log counts, removes a device,
/// and so does one it approved: a `DeviceRemove` from any other log is ignored, and the creator is
/// never removed. Two removals of one device keep the lower number. Only a cut by the creator
/// voids the removals past it: two devices that remove each other are then both out, whatever the
/// order the logs arrive in.
fn cuts<'a>(
    origin: &Origin,
    ordered: &[&'a Entry],
    members: &BTreeSet<&DeviceId>,
) -> BTreeMap<&'a DeviceId, u64> {
    let mut cuts: BTreeMap<&DeviceId, u64> = BTreeMap::new();
    if !members.contains(&origin.genesis) {
        return cuts;
    }
    let mut approved: BTreeSet<&DeviceId> = BTreeSet::new();
    for entry in ordered
        .iter()
        .filter(|entry| entry.device == origin.genesis)
    {
        if let Op::DeviceAdd { device, .. } = &entry.op {
            approved.insert(device);
        }
        note_removal(&mut cuts, origin, entry);
    }
    let by_creator: BTreeMap<&DeviceId, u64> = cuts.clone();
    for entry in ordered.iter().filter(|entry| {
        entry.device != origin.genesis
            && approved.contains(&entry.device)
            && members.contains(&entry.device)
            && within(&by_creator, &entry.device, entry.seq)
    }) {
        note_removal(&mut cuts, origin, entry);
    }
    cuts
}

/// Adds the cut `entry` makes to `cuts`, when it is a removal of a device other than the creator.
fn note_removal<'a>(cuts: &mut BTreeMap<&'a DeviceId, u64>, origin: &Origin, entry: &'a Entry) {
    if let Op::DeviceRemove { device, last_seq } = &entry.op
        && *device != origin.genesis
    {
        cuts.entry(device)
            .and_modify(|last| *last = (*last).min(*last_seq))
            .or_insert(*last_seq);
    }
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
            is_shared: false,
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
            name: None,
        })
    }

    fn call(letter: &str, name: &str) -> Fallible<Op> {
        Ok(Op::DeviceAdd {
            device: device(letter)?,
            name: Some(name.to_owned()),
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
    fn a_removal_counts_from_an_approved_device_and_never_against_the_creator() -> TestResult {
        let approved: Roster = roster(vec![
            entry("a", 2, add("b")?)?,
            entry("b", 2, remove("c", 1)?)?,
            entry("b", 3, remove("a", 1)?)?,
        ])?;
        let waiting: Roster = roster(vec![entry("b", 2, remove("c", 1)?)?])?;
        assert_eq!(approved.standing(&device("c")?), Standing::Removed);
        assert_eq!(approved.standing(&device("a")?), Standing::Creator);
        assert_eq!(waiting.standing(&device("c")?), Standing::Waiting);
        Ok(())
    }

    #[test]
    fn a_removal_past_the_cut_of_the_creator_is_void_and_one_at_the_cut_counts() -> TestResult {
        let standing = |last_seq: u64| -> Fallible<Standing> {
            let roster: Roster = roster(vec![
                entry("a", 2, add("b")?)?,
                entry("a", 3, add("c")?)?,
                entry("a", 4, remove("b", last_seq)?)?,
                entry("b", 2, remove("c", 1)?)?,
            ])?;
            Ok(roster.standing(&device("c")?))
        };
        assert_eq!(standing(1)?, Standing::Approved);
        assert_eq!(standing(2)?, Standing::Removed);
        Ok(())
    }

    #[test]
    fn two_devices_that_remove_each_other_are_both_out() -> TestResult {
        let roster: Roster = roster(vec![
            entry("a", 2, add("b")?)?,
            entry("a", 3, add("c")?)?,
            entry("b", 2, remove("c", 1)?)?,
            entry("c", 2, remove("b", 1)?)?,
        ])?;
        let standings: [Standing; 2] = [device("b")?, device("c")?].map(|id| roster.standing(&id));
        assert_eq!(standings, [Standing::Removed, Standing::Removed]);
        Ok(())
    }

    #[test]
    fn no_device_is_approved_while_the_log_of_the_creator_is_not_whole() -> TestResult {
        let roster: Roster = roster_when(vec![entry("a", 2, add("b")?)?], false)?;
        assert_eq!(roster.standing(&device("b")?), Standing::Waiting);
        Ok(())
    }

    #[test]
    fn the_last_name_wins_whoever_gave_it_and_one_from_a_waiting_device_is_ignored() -> TestResult {
        let own = |name: &str| Op::DeviceName {
            name: name.to_owned(),
        };
        let roster: Roster = roster(vec![
            entry("a", 2, add("b")?)?,
            entry("b", 2, own("Device"))?,
            entry("a", 3, call("b", "Laptop")?)?,
            entry("a", 4, own("Tower"))?,
            entry("b", 5, call("a", "Desk")?)?,
            entry("c", 9, call("a", "Fooled")?)?,
        ])?;
        assert_eq!(roster.name(&device("b")?), Some("Laptop"));
        assert_eq!(roster.name(&device("a")?), Some("Desk"));
        Ok(())
    }

    #[test]
    fn a_name_from_an_approved_device_approves_no_one() -> TestResult {
        let roster: Roster = roster(vec![
            entry("a", 2, add("b")?)?,
            entry("b", 2, call("c", "Mine")?)?,
        ])?;
        assert_eq!(roster.standing(&device("c")?), Standing::Waiting);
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
            entry("b", 2, name("Device"))?,
            entry("a", 2, remove("b", 3)?)?,
        ])?;
        assert_eq!(roster.name(&device("b")?), Some("Laptop"));
        assert_eq!(roster.name(&device("c")?), None);
        Ok(())
    }
}
