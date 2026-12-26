use std::path::PathBuf;

use super::*;
use crate::index::{Node, NodeId, NodeKind};
use crate::oplog::{Action, Head, Place, log_path};
use crate::testing::{ScratchDir, TestResult, import};
use crate::vault::LogEnd;
use crate::vault::tests::{names, read_back};

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

/// Keys one owner but the first may name.
const MOST_KEYS_OF_ONE: usize = 100;
const SECRET: &str = "4b0c1f8e6a2d49f7";

/// The people of one shared folder, each with their own copy of it.
struct People {
    scratch: ScratchDir,
}

impl People {
    fn new() -> Fallible<Self> {
        Ok(Self {
            scratch: ScratchDir::new()?,
        })
    }

    fn devices_of(&self, name: &str) -> PathBuf {
        self.scratch.0.join(name).join("devices")
    }

    fn vault_of(&self, name: &str) -> Vault {
        Vault::new(self.scratch.0.join(name).join("shared"), SHARED_KDF)
            .with_devices(self.devices_of(name))
            .with_device_name(name.to_owned())
    }

    /// "ana" makes the folder "Trip" and opens it.
    fn ana(&self) -> Fallible<Vault> {
        let ana: Vault = self.vault_of("ana");
        ana.create_shared(VaultId::generate()?, SECRET, "Trip")?;
        ana.unlock(SECRET)?;
        Ok(ana)
    }

    /// `name` joins the folder `host` lets them into, opens it and gets all it holds.
    fn join(&self, host: &Vault, name: &str, role: Role) -> Fallible<Vault> {
        let device: Device = Device::generate()?;
        let files: SharedFiles = host.let_into_folder(&device.id(), role)?;
        std::fs::create_dir_all(self.scratch.0.join(name))?;
        let guest: Vault = self.vault_of(name);
        Vault::write_shared(
            guest.root(),
            &files,
            &host.device_id()?,
            &device,
            &Devices::new(self.devices_of(name)),
            SECRET,
        )?;
        guest.unlock(SECRET)?;
        guest.rename_this_device(name)?;
        meet(host, &guest)?;
        Ok(guest)
    }
}

/// Gives `to` the logs `from` has more of: keys first, then logs. Refused parts are skipped.
fn pull_logs(from: &Vault, to: &Vault) -> TestResult {
    to.offer_folder_keys(&from.folder_keys()?)?;
    let own: DeviceId = to.device_id()?;
    for theirs in from.log_ends()? {
        if theirs.device == own {
            continue;
        }
        let ours: Option<LogEnd> = to
            .log_ends()?
            .into_iter()
            .find(|end| end.device == theirs.device);
        let mut at: LogEnd = ours.unwrap_or(LogEnd {
            device: theirs.device.clone(),
            head: Head::EMPTY,
        });
        while at.head.seq < theirs.head.seq {
            let Ok(part) = from.log_part(&at) else { break };
            match to.receive_log_part(&at.device, &part) {
                Ok(next) if next.head.seq > at.head.seq => at = next,
                _ => break,
            }
        }
    }
    Ok(())
}

fn pull(from: &Vault, to: &Vault) -> TestResult {
    pull_logs(from, to)?;
    pull_logs(from, to)?;
    for blob in to.missing_blobs()? {
        if let Ok(part) = from.blob_part(&blob.id, blob.received, blob.total) {
            to.receive_blob_part(&blob.id, blob.received, &part)?;
        }
    }
    Ok(())
}

/// Both end with what the other has.
fn meet(one: &Vault, other: &Vault) -> TestResult {
    pull(one, other)?;
    pull(other, one)?;
    pull(one, other)
}

/// Writes `ops` in the log of `vault` without asking what its user may do.
fn force(vault: &Vault, ops: Vec<Op>) -> TestResult {
    Ok(vault.while_syncable(|log, key, _| log.append_after_opening(key, ops))?)
}

fn sorted(vault: &Vault) -> Fallible<Vec<String>> {
    let mut listed: Vec<String> = names(vault)?;
    listed.sort();
    Ok(listed)
}

fn role(vault: &Vault) -> Fallible<Option<Role>> {
    Ok(vault.shared_folder()?.role)
}

fn reason<T: std::fmt::Debug>(result: Result<T, VaultError>) -> String {
    match result {
        Err(VaultError::Rejected(reason)) => reason,
        other => format!("{other:?}"),
    }
}

#[test]
fn someone_let_in_sees_the_folder_and_what_they_add_reaches_the_others() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let plan: Node = import(&ana, &people.scratch, "plan.txt", b"the plan")?;
    let bo: Vault = people.join(&ana, "bo", Role::Editor)?;
    let photo: Node = import(&bo, &people.scratch, "photo.txt", b"a photo")?;
    meet(&ana, &bo)?;
    assert_eq!(sorted(&ana)?, ["photo.txt", "plan.txt"]);
    assert_eq!(ana.nodes()?, bo.nodes()?);
    assert_eq!(read_back(&bo, &plan)?, b"the plan");
    assert_eq!(read_back(&ana, &photo)?, b"a photo");
    let seen: SharedFolder = bo.shared_folder()?;
    assert_eq!(
        (seen.name.as_deref(), seen.role),
        (Some("Trip"), Some(Role::Editor))
    );
    Ok(())
}

#[test]
fn each_role_is_refused_what_the_others_would_not_count() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let plan: Node = import(&ana, &people.scratch, "plan.txt", b"the plan")?;
    let (bo, cy): (Vault, Vault) = (
        people.join(&ana, "bo", Role::Editor)?,
        people.join(&ana, "cy", Role::Viewer)?,
    );
    bo.trash(std::slice::from_ref(&plan.id))?;
    assert_eq!(
        reason(bo.purge(std::slice::from_ref(&plan.id))),
        ONLY_OWNERS
    );
    assert_eq!(reason(bo.rename_shared_folder("Mine")), ONLY_OWNERS);
    assert_eq!(
        reason(bo.grant(&cy.device_id()?, Role::Editor)),
        ONLY_OWNERS
    );
    assert_eq!(reason(bo.remove_member(&cy.device_id()?)), ONLY_OWNERS);
    assert_eq!(reason(cy.create_folder(None, "New")), ONLY_VIEW);
    assert_eq!(read_back(&cy, &plan)?, b"the plan");
    Ok(())
}

/// A hostile editor writes what their Fortress would refuse: nothing is lost elsewhere.
#[test]
fn a_forged_deletion_role_or_key_changes_nothing_for_the_others() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let plan: Node = import(&ana, &people.scratch, "plan.txt", b"the plan")?;
    let bo: Vault = people.join(&ana, "bo", Role::Editor)?;
    let own: DeviceId = bo.device_id()?;
    let forged: MasterKey = MasterKey::generate()?;
    let turn: u64 = 1_000;
    force(
        &bo,
        vec![
            Op::Grant {
                device: own.clone(),
                role: Role::Owner,
                after_seq: 0,
                turn,
            },
            Op::Purge {
                ids: vec![plan.id.clone()],
            },
            Op::DeviceRemove {
                device: ana.device_id()?,
                last_seq: 0,
            },
            Op::KeyChange {
                name: forged.folder_key_name(),
                turn,
                without: BTreeSet::new(),
            },
        ],
    )?;
    let key_before: MasterKey = ana.key()?;
    meet(&ana, &bo)?;
    assert_eq!(sorted(&ana)?, ["plan.txt"]);
    assert_eq!(read_back(&ana, &plan)?, b"the plan");
    assert_eq!(role(&ana)?, Some(Role::Owner));
    assert!(ana.key()?.is_same(&key_before));
    assert_eq!(
        ana.known_devices()?
            .iter()
            .find(|device| device.id == own)
            .and_then(|device| device.role),
        Some(Role::Editor)
    );
    Ok(())
}

/// A file listed without its hash, or under the id of another one, is not taken.
#[test]
fn a_file_that_could_be_swapped_for_another_is_not_listed() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let plan: Node = import(&ana, &people.scratch, "plan.txt", b"the plan")?;
    let bo: Vault = people.join(&ana, "bo", Role::Editor)?;
    let listed = |id: NodeId, name: &str, hash: Option<String>| Op::Create {
        id,
        name: name.to_owned(),
        place: Place::Folder { parent: None },
        modified: 1,
        kind: NodeKind::File {
            size: 8,
            mime: "text/plain".to_owned(),
            taken: None,
            hash,
            zone: None,
        },
    };
    force(
        &bo,
        vec![
            listed(
                NodeId::generate_for(bo.device_id()?.as_str())?,
                "unproved.txt",
                None,
            ),
            listed(NodeId::generate()?, "stray.txt", Some("00".repeat(32))),
            listed(plan.id.clone(), "other.txt", Some("00".repeat(32))),
        ],
    )?;
    meet(&ana, &bo)?;
    assert_eq!(sorted(&ana)?, ["plan.txt"]);
    assert_eq!(read_back(&ana, &plan)?, b"the plan");
    Ok(())
}

#[test]
fn someone_removed_gets_nothing_new_even_from_one_who_does_not_know() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let (bo, cy): (Vault, Vault) = (
        people.join(&ana, "bo", Role::Editor)?,
        people.join(&ana, "cy", Role::Editor)?,
    );
    meet(&ana, &bo)?;
    let removed: DeviceId = cy.device_id()?;
    ana.remove_member(&removed)?;
    let secret: Node = import(&ana, &people.scratch, "secret.txt", b"for bo")?;
    assert!(!ana.may_sync_with(&removed)?);
    // Bo has not heard of the removal, and gives what they have.
    pull(&bo, &cy)?;
    let sealed: Vec<u8> = std::fs::read(ana.blob_path(&secret.id))?;
    assert!(crate::crypto::decrypt_bytes(&cy.key()?, &sealed).is_err());
    assert_eq!(names(&cy)?, Vec::<String>::new());
    pull(&ana, &bo)?;
    assert!(!bo.may_sync_with(&removed)?);
    assert_eq!(read_back(&bo, &secret)?, b"for bo");
    Ok(())
}

#[test]
fn what_the_removed_person_did_before_stays_and_what_they_do_after_does_not() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let bo: Vault = people.join(&ana, "bo", Role::Editor)?;
    let kept: Node = import(&bo, &people.scratch, "kept.txt", b"kept")?;
    meet(&ana, &bo)?;
    ana.remove_member(&bo.device_id()?)?;
    import(&bo, &people.scratch, "late.txt", b"late")?;
    pull(&bo, &ana)?;
    assert_eq!(names(&ana)?, ["kept.txt"]);
    assert_eq!(read_back(&ana, &kept)?, b"kept");
    // Once they hear of it, their copy stays readable and takes no change.
    pull(&ana, &bo)?;
    assert_eq!(role(&bo)?, None);
    assert_eq!(read_back(&bo, &kept)?, b"kept");
    assert_eq!(reason(bo.create_folder(None, "New")), NO_PLACE);
    Ok(())
}

#[test]
fn the_new_key_and_the_old_files_are_there_after_a_lock() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let plan: Node = import(&ana, &people.scratch, "plan.txt", b"the plan")?;
    let (bo, cy): (Vault, Vault) = (
        people.join(&ana, "bo", Role::Editor)?,
        people.join(&ana, "cy", Role::Viewer)?,
    );
    ana.remove_member(&cy.device_id()?)?;
    let after: Node = import(&ana, &people.scratch, "after.txt", b"after")?;
    meet(&ana, &bo)?;
    for vault in [&ana, &bo] {
        let used: MasterKey = vault.key()?;
        vault.lock()?;
        vault.unlock(SECRET)?;
        assert!(vault.key()?.is_same(&used));
        assert_eq!(vault.key()?.folder_keys().len(), 2);
        assert_eq!(read_back(vault, &plan)?, b"the plan");
        assert_eq!(read_back(vault, &after)?, b"after");
    }
    assert!(ana.key()?.is_same(&bo.key()?));
    // Someone let in later reads the files of both keys.
    let di: Vault = people.join(&bo_as_owner(&ana, &bo)?, "di", Role::Viewer)?;
    assert_eq!(read_back(&di, &plan)?, b"the plan");
    assert_eq!(read_back(&di, &after)?, b"after");
    Ok(())
}

/// `ana` makes `bo` an owner; returns their vault, opened again.
fn bo_as_owner(ana: &Vault, bo: &Vault) -> Fallible<Vault> {
    ana.grant(&bo.device_id()?, Role::Owner)?;
    meet(ana, bo)?;
    bo.lock()?;
    let again: Vault = Vault::new(bo.root().to_path_buf(), SHARED_KDF)
        .with_devices(bo.root().with_file_name("devices"));
    again.unlock(SECRET)?;
    Ok(again)
}

#[test]
fn a_second_owner_goes_on_alone_and_cannot_touch_the_first() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let (bo, cy): (Vault, Vault) = (
        people.join(&ana, "bo", Role::Owner)?,
        people.join(&ana, "cy", Role::Editor)?,
    );
    meet(&ana, &bo)?;
    let first: DeviceId = ana.device_id()?;
    ana.lock()?;
    assert_eq!(reason(bo.remove_member(&first)), FIRST_OWNER);
    assert_eq!(
        reason(bo.grant(&cy.device_id()?, Role::Owner)),
        ONLY_FIRST_OWNER
    );
    let di: Vault = people.join(&bo, "di", Role::Editor)?;
    bo.remove_member(&cy.device_id()?)?;
    let file: Node = import(&di, &people.scratch, "di.txt", b"from di")?;
    meet(&bo, &di)?;
    assert_eq!(read_back(&bo, &file)?, b"from di");
    ana.unlock(SECRET)?;
    meet(&ana, &bo)?;
    assert_eq!(names(&ana)?, ["di.txt"]);
    assert!(ana.key()?.is_same(&bo.key()?));
    Ok(())
}

/// Each owner's new key went to the person the other removed: one more key follows.
#[test]
fn two_removals_at_the_same_time_end_with_a_key_neither_person_has() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let bo: Vault = people.join(&ana, "bo", Role::Owner)?;
    let cy: Vault = people.join(&ana, "cy", Role::Editor)?;
    let di: Vault = people.join(&ana, "di", Role::Editor)?;
    meet(&ana, &bo)?;
    ana.remove_member(&cy.device_id()?)?;
    bo.remove_member(&di.device_id()?)?;
    pull(&ana, &di)?;
    pull(&bo, &cy)?;
    meet(&ana, &bo)?;
    assert!(ana.renew_folder_key()?);
    meet(&ana, &bo)?;
    assert!(!ana.renew_folder_key()? && !bo.renew_folder_key()?);
    let used: MasterKey = ana.key()?;
    assert!(bo.key()?.is_same(&used));
    for removed in [&cy, &di] {
        let held: Vec<MasterKey> = removed.key()?.folder_keys();
        assert!(!held.iter().any(|key| key.is_same(&used)));
    }
    Ok(())
}

#[test]
fn a_change_travels_through_someone_else() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let (bo, cy): (Vault, Vault) = (
        people.join(&ana, "bo", Role::Viewer)?,
        people.join(&ana, "cy", Role::Editor)?,
    );
    import(&cy, &people.scratch, "cy.txt", b"from cy")?;
    meet(&ana, &bo)?;
    meet(&bo, &cy)?;
    meet(&bo, &ana)?;
    assert_eq!(names(&ana)?, ["cy.txt"]);
    assert_eq!(ana.nodes()?, cy.nodes()?);
    Ok(())
}

#[test]
fn a_damaged_log_of_one_person_does_not_stop_the_others_and_heals() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let (bo, cy): (Vault, Vault) = (
        people.join(&ana, "bo", Role::Editor)?,
        people.join(&ana, "cy", Role::Editor)?,
    );
    import(&cy, &people.scratch, "cy.txt", b"from cy")?;
    meet(&ana, &cy)?;
    let path: PathBuf = log_path(ana.root(), &cy.device_id()?);
    let mut bytes: Vec<u8> = std::fs::read(&path)?;
    let last: usize = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(&path, &bytes)?;
    import(&bo, &people.scratch, "bo.txt", b"from bo")?;
    meet(&ana, &bo)?;
    assert!(names(&ana)?.contains(&"bo.txt".to_owned()));
    meet(&ana, &cy)?;
    assert_eq!(sorted(&ana)?, ["bo.txt", "cy.txt"]);
    Ok(())
}

/// Someone who may only look names many keys and gives them: none is taken.
#[test]
fn keys_named_by_someone_who_is_no_owner_are_never_kept() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let bo: Vault = people.join(&ana, "bo", Role::Viewer)?;
    let mut keys: Vec<MasterKey> = Vec::new();
    for _ in 0..20 {
        keys.push(MasterKey::generate()?);
    }
    let named = |key: &MasterKey| Op::KeyChange {
        name: key.folder_key_name(),
        turn: 1,
        without: BTreeSet::new(),
    };
    force(&bo, keys.iter().map(named).collect())?;
    ana.offer_folder_keys(&MasterKey::to_wire(&keys))?;
    meet(&ana, &bo)?;
    assert_eq!(ana.key()?.folder_keys().len(), 1);
    Ok(())
}

/// A second owner makes up the highest turn for a key no one has: once they are removed, the
/// folder goes on as before.
#[test]
fn an_owner_cannot_block_the_folder_after_their_removal() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let bo: Vault = people.join(&ana, "bo", Role::Owner)?;
    let cy: Vault = people.join(&ana, "cy", Role::Editor)?;
    force(
        &bo,
        vec![Op::KeyChange {
            name: MasterKey::generate()?.folder_key_name(),
            turn: u64::MAX,
            without: BTreeSet::new(),
        }],
    )?;
    meet(&ana, &bo)?;
    ana.remove_member(&bo.device_id()?)?;
    meet(&ana, &cy)?;
    assert!(!ana.renew_folder_key()?);
    import(&ana, &people.scratch, "ana.txt", b"from ana")?;
    import(&cy, &people.scratch, "cy.txt", b"from cy")?;
    meet(&ana, &cy)?;
    assert_eq!(sorted(&ana)?, ["ana.txt", "cy.txt"]);
    assert_eq!(sorted(&cy)?, sorted(&ana)?);
    Ok(())
}

/// A second owner names more keys than they may, to leave no room for the one that would follow
/// their removal.
#[test]
fn an_owner_cannot_fill_the_folder_with_keys() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let bo: Vault = people.join(&ana, "bo", Role::Owner)?;
    let mut keys: Vec<MasterKey> = Vec::new();
    for _ in 0..=MOST_KEYS_OF_ONE {
        keys.push(MasterKey::generate()?);
    }
    let named = |(key, turn): (&MasterKey, u64)| Op::KeyChange {
        name: key.folder_key_name(),
        turn,
        without: BTreeSet::new(),
    };
    force(&bo, keys.iter().zip(2..).map(named).collect())?;
    ana.offer_folder_keys(&MasterKey::to_wire(&keys))?;
    meet(&ana, &bo)?;
    assert_eq!(ana.key()?.folder_keys().len(), 1 + MOST_KEYS_OF_ONE);
    ana.remove_member(&bo.device_id()?)?;
    import(&ana, &people.scratch, "ana.txt", b"from ana")?;
    assert_eq!(names(&ana)?, ["ana.txt"]);
    Ok(())
}

#[test]
fn someone_who_may_only_look_cannot_fill_the_others_with_changes() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let bo: Vault = people.join(&ana, "bo", Role::Viewer)?;
    let name = |number: u64| Op::DeviceName {
        name: format!("bo {number}"),
    };
    force(&bo, (0..=VIEWER_LIMIT.entries).map(name).collect())?;
    let device: DeviceId = bo.device_id()?;
    let held: Option<LogEnd> = ana.log_ends()?.into_iter().find(|end| end.device == device);
    let part: Vec<u8> = bo.log_part(&held.ok_or("no log")?)?;
    assert!(reason(ana.receive_log_part(&device, &part)).contains("too long"));
    Ok(())
}

/// A date no clock shows and folders nested without end, as a hostile editor may write them.
#[test]
fn an_absurd_date_or_depth_is_brought_back_within_bounds() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let bo: Vault = people.join(&ana, "bo", Role::Editor)?;
    let own: DeviceId = bo.device_id()?;
    let mut parent: Option<NodeId> = None;
    let mut ops: Vec<Op> = Vec::new();
    for _ in 0..200 {
        let id: NodeId = NodeId::generate_for(own.as_str())?;
        ops.push(Op::Create {
            id: id.clone(),
            name: "deep".to_owned(),
            place: Place::Folder { parent },
            modified: u64::MAX,
            kind: NodeKind::Folder,
        });
        parent = Some(id);
    }
    force(&bo, ops)?;
    meet(&ana, &bo)?;
    let nodes: Vec<Node> = ana.nodes()?;
    assert_eq!(nodes.len(), 200);
    assert_eq!(nodes.iter().filter(|node| node.parent.is_none()).count(), 4);
    assert!(
        nodes
            .iter()
            .all(|node| node.modified < u64::from(u32::MAX) * 100)
    );
    Ok(())
}

#[test]
fn someone_named_like_another_or_like_the_user_is_told_apart() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let bo: Vault = people.join(&ana, "bo", Role::Viewer)?;
    let device: DeviceId = bo.device_id()?;
    let short: String = device.as_str().chars().take(6).collect();
    for name in ["You", "ana"] {
        bo.rename_this_device(name)?;
        meet(&ana, &bo)?;
        let shown: Option<String> = ana
            .known_devices()?
            .into_iter()
            .find(|known| known.id == device)
            .and_then(|known| known.name);
        assert_eq!(shown, Some(format!("{name} ({short})")));
    }
    Ok(())
}

#[test]
fn a_key_no_owner_named_is_never_kept() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let stray: [MasterKey; 2] = [MasterKey::generate()?, MasterKey::generate()?];
    ana.offer_folder_keys(&MasterKey::to_wire(&stray))?;
    assert_eq!(reason(ana.offer_folder_keys(b"short")), NOT_A_FOLDER);
    let bo: Vault = people.join(&ana, "bo", Role::Editor)?;
    import(&bo, &people.scratch, "bo.txt", b"from bo")?;
    meet(&ana, &bo)?;
    assert_eq!(ana.key()?.folder_keys().len(), 1);
    Ok(())
}

#[test]
fn the_activity_names_who_did_what() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let bo: Vault = people.join(&ana, "bo", Role::Editor)?;
    bo.create_folder(None, "Beach")?;
    meet(&ana, &bo)?;
    let told: Vec<(Option<String>, bool, Action, Option<String>)> = ana
        .activity()?
        .into_iter()
        .map(|deed| (deed.who, deed.is_me, deed.action, deed.subject))
        .collect();
    let name = |name: &str| Some(name.to_owned());
    assert_eq!(
        told,
        [
            (name("bo"), false, Action::Added, name("Beach")),
            (name("ana"), true, Action::LetIn, name("bo")),
            (name("ana"), true, Action::NamedFolder, name("Trip")),
        ]
    );
    Ok(())
}

#[test]
fn a_new_role_counts_from_the_moment_it_is_given() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let bo: Vault = people.join(&ana, "bo", Role::Editor)?;
    bo.create_folder(None, "Before")?;
    meet(&ana, &bo)?;
    ana.grant(&bo.device_id()?, Role::Viewer)?;
    meet(&ana, &bo)?;
    assert_eq!(names(&ana)?, ["Before"]);
    assert_eq!(reason(bo.create_folder(None, "After")), ONLY_VIEW);
    ana.grant(&bo.device_id()?, Role::Editor)?;
    meet(&ana, &bo)?;
    bo.create_folder(None, "Again")?;
    meet(&ana, &bo)?;
    assert_eq!(sorted(&ana)?, ["Again", "Before"]);
    Ok(())
}

#[test]
fn a_folder_someone_does_not_own_is_not_taken_from_them() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let bo: Vault = people.join(&ana, "bo", Role::Editor)?;
    let device: Device = Device::generate()?;
    let files: SharedFiles = ana.let_into_folder(&device.id(), Role::Editor)?;
    let root: PathBuf = people.scratch.0.join("taken");
    let written: Result<Joined, VaultError> = Vault::write_shared(
        &root,
        &files,
        &bo.device_id()?,
        &device,
        &Devices::new(people.devices_of("taken")),
        SECRET,
    );
    assert_eq!(reason(written.map(drop)), NOT_A_FOLDER);
    assert!(!root.exists());
    Ok(())
}

#[test]
fn a_shared_folder_is_never_rekeyed_or_changed_like_a_vault() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let other: DeviceId = Device::generate()?.id();
    assert!(ana.begin_rekey(SECRET).is_err());
    assert!(ana.approve_device(&other).is_err());
    assert!(ana.remove_device(&other).is_err());
    let header: serde_json::Value =
        serde_json::from_slice(&std::fs::read(ana.root().join("vault.json"))?)?;
    assert_eq!(header["version"], 4);
    Ok(())
}

#[test]
fn a_folder_left_is_gone_from_this_pc() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let id: VaultId = ana.shared_folder()?.id;
    ana.lock()?;
    let devices: Devices = Devices::new(people.devices_of("ana"));
    forget_shared(ana.root(), &devices, &id)?;
    assert!(!ana.root().exists() && !devices.path(&id).exists());
    Ok(())
}

#[test]
fn what_someone_else_added_leaves_the_folder_marked_as_from_the_internet() -> TestResult {
    let people: People = People::new()?;
    let ana: Vault = people.ana()?;
    let own: Node = import(&ana, &people.scratch, "plan.txt", b"the plan")?;
    let bo: Vault = people.join(&ana, "bo", Role::Editor)?;
    let theirs: Node = import(&bo, &people.scratch, "setup.txt", b"run me")?;
    meet(&ana, &bo)?;
    let marked: Vec<String> = ana
        .export_plan(&[own.id, theirs.id])?
        .into_iter()
        .filter(|item| matches!(item.node.kind, NodeKind::File { zone: Some(_), .. }))
        .map(|item| item.node.name)
        .collect();
    assert_eq!(marked, ["setup.txt"]);
    Ok(())
}
