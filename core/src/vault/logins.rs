//! The passwords the vault keeps. Each login is a record of its own, whose fields carry the time
//! they were set: what two devices changed apart merges field by field, and a password that lost
//! stays in the history of its login. Nothing here is ever listed with its secrets.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::MutexGuard;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::records::{Record, replaceable};
use super::stamped::{Stamped, milliseconds};
use super::{Vault, VaultError};
use crate::index::{IndexError, NodeId, RecordKind};
use crate::password;
use crate::secret::Secret;

const VERSION: u32 = 1;
const MOST_PAST_PASSWORDS: usize = 10;
const MOST_FIELD_BYTES: usize = 64 * 1024;
/// Far above what a person keeps; it bounds what an import may write.
pub const MOST_LOGINS: usize = 20_000;

/// The part of a login a value is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LoginField {
    Title,
    Username,
    Password,
    Website,
    Notes,
    /// The secret one-time codes are made from, as text or as an `otpauth://` address.
    Otp,
}

/// New values for some fields; an empty one clears its field.
pub type LoginChange = BTreeMap<LoginField, Secret>;

/// A login as it is listed: what tells it from the others, and no secret.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginSummary {
    pub id: NodeId,
    pub title: String,
    pub username: String,
    pub website: String,
    /// The fields that have a value.
    pub holds: Vec<LoginField>,
    /// When the password was set, in milliseconds since the Unix epoch.
    pub password_at: Option<u64>,
    /// Too easy to guess.
    pub weak: bool,
    /// Another login has the same password.
    pub reused: bool,
}

/// A password a login had before.
#[derive(Serialize)]
pub struct PastPassword {
    pub at: u64,
    pub password: Secret,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Login {
    version: u32,
    /// The same in every record of this login.
    id: NodeId,
    fields: BTreeMap<LoginField, Option<Stamped<Secret>>>,
    #[serde(default)]
    past: Vec<Stamped<Secret>>,
}

impl Login {
    fn new(id: NodeId) -> Self {
        Self {
            version: VERSION,
            id,
            fields: BTreeMap::new(),
            past: Vec::new(),
        }
    }

    fn stamped(&self, field: LoginField) -> Option<&Stamped<Secret>> {
        self.fields.get(&field).and_then(Option::as_ref)
    }

    /// The value of a field, empty when it has none.
    fn text(&self, field: LoginField) -> &str {
        self.stamped(field)
            .map_or("", |stamped| stamped.value.as_str())
    }

    fn merge(&mut self, other: Self) {
        self.past.extend(other.past);
        for (field, theirs) in other.fields {
            let mine: &mut Option<Stamped<Secret>> = self.fields.entry(field).or_default();
            let (lost, kept) = if *mine < theirs {
                (mine.take(), theirs)
            } else {
                (theirs, mine.take())
            };
            if field == LoginField::Password {
                self.past.extend(lost);
            }
            *mine = kept;
        }
        self.tidy_past();
    }

    fn apply(&mut self, change: &LoginChange, now: u64) {
        for (field, value) in change {
            if self.text(*field) == value.as_str() {
                continue;
            }
            let slot: &mut Option<Stamped<Secret>> = self.fields.entry(*field).or_default();
            if *field == LoginField::Password {
                self.past.extend(slot.clone());
            }
            Stamped::set(slot, value.clone(), now);
        }
        self.tidy_past();
    }

    /// Newest first, each password once, without the one in use.
    fn tidy_past(&mut self) {
        let current: Secret = Secret::from(self.text(LoginField::Password));
        self.past.sort_by(|one, other| other.cmp(one));
        let mut kept: Vec<Stamped<Secret>> = Vec::new();
        for past in self.past.drain(..) {
            if kept.len() == MOST_PAST_PASSWORDS {
                break;
            }
            let known: bool = kept.iter().any(|kept| kept.value == past.value);
            if !known && past.value != current && !past.value.as_str().is_empty() {
                kept.push(past);
            }
        }
        self.past = kept;
    }

    fn summary(&self, uses: &HashMap<&str, usize>) -> LoginSummary {
        let password: &str = self.text(LoginField::Password);
        let has_password: bool = !password.is_empty();
        LoginSummary {
            id: self.id.clone(),
            title: self.text(LoginField::Title).to_owned(),
            username: self.text(LoginField::Username).to_owned(),
            website: self.text(LoginField::Website).to_owned(),
            holds: self
                .fields
                .keys()
                .copied()
                .filter(|field| !self.text(*field).is_empty())
                .collect(),
            password_at: self
                .stamped(LoginField::Password)
                .filter(|_| has_password)
                .map(|stamped| stamped.at),
            weak: has_password && password::weakness(password).is_some(),
            reused: uses.get(password).is_some_and(|uses| *uses > 1),
        }
    }

    /// What makes two logins the same to an import.
    fn identity(&self) -> [&str; 4] {
        [
            LoginField::Title,
            LoginField::Username,
            LoginField::Password,
            LoginField::Website,
        ]
        .map(|field| self.text(field))
    }

    fn sealed_json(&self) -> Result<Zeroizing<Vec<u8>>, VaultError> {
        Ok(Zeroizing::new(serde_json::to_vec(self)?))
    }
}

/// A login with every record that holds a part of it.
struct Kept {
    login: Login,
    records: Vec<Record>,
}

/// Refuses a change Fortress could not show, or that names nothing.
fn check(change: &LoginChange) -> Result<(), VaultError> {
    let too_long: bool = change
        .values()
        .any(|value| value.as_str().len() > MOST_FIELD_BYTES);
    if too_long {
        return Err(VaultError::Rejected("That text is too long.".to_owned()));
    }
    let unnamed: bool = change
        .get(&LoginField::Title)
        .is_some_and(|title| title.as_str().trim().is_empty());
    if unnamed {
        return Err(VaultError::Rejected(
            "Write a name for this login.".to_owned(),
        ));
    }
    Ok(())
}

impl Vault {
    /// Every login by id, its records merged.
    fn kept_logins(&self) -> Result<BTreeMap<NodeId, Kept>, VaultError> {
        let mut kept: BTreeMap<NodeId, Kept> = BTreeMap::new();
        for record in self.records(RecordKind::Login)? {
            let Some(login) = record.parse::<Login>().filter(|one| one.version <= VERSION) else {
                continue;
            };
            match kept.get_mut(&login.id) {
                Some(known) => {
                    known.login.merge(login);
                    known.records.push(record);
                }
                None => {
                    kept.insert(
                        login.id.clone(),
                        Kept {
                            login,
                            records: vec![record],
                        },
                    );
                }
            }
        }
        Ok(kept)
    }

    fn kept_login(&self, id: &NodeId) -> Result<Kept, VaultError> {
        self.kept_logins()?
            .remove(id)
            .ok_or_else(|| IndexError::NotFound.into())
    }

    pub fn logins(&self) -> Result<Vec<LoginSummary>, VaultError> {
        let kept: BTreeMap<NodeId, Kept> = self.kept_logins()?;
        let mut uses: HashMap<&str, usize> = HashMap::new();
        for Kept { login, .. } in kept.values() {
            let password: &str = login.text(LoginField::Password);
            if !password.is_empty() {
                *uses.entry(password).or_default() += 1;
            }
        }
        Ok(kept
            .values()
            .map(|kept| kept.login.summary(&uses))
            .collect())
    }

    /// One field of one login, empty when it has none.
    pub fn login_field(&self, id: &NodeId, field: LoginField) -> Result<Secret, VaultError> {
        Ok(Secret::from(self.kept_login(id)?.login.text(field)))
    }

    pub fn past_passwords(&self, id: &NodeId) -> Result<Vec<PastPassword>, VaultError> {
        Ok(self
            .kept_login(id)?
            .login
            .past
            .into_iter()
            .map(|past| PastPassword {
                at: past.at,
                password: past.value,
            })
            .collect())
    }

    /// Changes a login, or adds one when `id` is `None`; returns its id.
    pub fn save_login(
        &self,
        id: Option<&NodeId>,
        change: &LoginChange,
    ) -> Result<NodeId, VaultError> {
        check(change)?;
        let _changing: MutexGuard<'_, ()> = self.record_change()?;
        let mut kept: Kept = match id {
            Some(id) => self.kept_login(id)?,
            None if change.contains_key(&LoginField::Title) => Kept {
                login: Login::new(NodeId::generate()?),
                records: Vec::new(),
            },
            None => {
                return Err(VaultError::Rejected(
                    "Write a name for this login.".to_owned(),
                ));
            }
        };
        let now: u64 = milliseconds()?;
        kept.login.apply(change, now);
        self.write_record(
            RecordKind::Login,
            &kept.login.sealed_json()?,
            &replaceable(&kept.records, now),
        )?;
        Ok(kept.login.id)
    }

    /// Deletes a login for good, with its history.
    pub fn delete_login(&self, id: &NodeId) -> Result<(), VaultError> {
        let _changing: MutexGuard<'_, ()> = self.record_change()?;
        let records: Vec<Record> = self.kept_login(id)?.records;
        let ids: Vec<NodeId> = records.into_iter().map(|record| record.id).collect();
        self.delete_records(&ids)
    }

    /// Adds logins read from another password manager, except those the vault has already;
    /// returns how many were added.
    pub fn import_logins(&self, changes: &[LoginChange]) -> Result<usize, VaultError> {
        changes.iter().try_for_each(check)?;
        let _changing: MutexGuard<'_, ()> = self.record_change()?;
        let kept: BTreeMap<NodeId, Kept> = self.kept_logins()?;
        if kept.len() + changes.len() > MOST_LOGINS {
            return Err(VaultError::Rejected(format!(
                "A vault keeps at most {MOST_LOGINS} logins."
            )));
        }
        let now: u64 = milliseconds()?;
        let mut added: Vec<Login> = Vec::new();
        let mut known: BTreeSet<[Secret; 4]> = kept
            .values()
            .map(|kept| kept.login.identity().map(Secret::from))
            .collect();
        for change in changes {
            let mut login: Login = Login::new(NodeId::generate()?);
            login.apply(change, now);
            if known.insert(login.identity().map(Secret::from)) {
                added.push(login);
            }
        }
        let documents: Vec<Zeroizing<Vec<u8>>> = added
            .iter()
            .map(Login::sealed_json)
            .collect::<Result<Vec<Zeroizing<Vec<u8>>>, VaultError>>()?;
        self.write_records(RecordKind::Login, &documents)?;
        Ok(added.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{PASSWORD, ScratchDir, TestResult, new_vault};

    fn change(fields: &[(LoginField, &str)]) -> LoginChange {
        fields
            .iter()
            .map(|(field, value)| (*field, Secret::from(*value)))
            .collect()
    }

    fn mail(password: &str) -> LoginChange {
        change(&[
            (LoginField::Title, "Mail"),
            (LoginField::Username, "me"),
            (LoginField::Password, password),
        ])
    }

    #[test]
    fn a_login_is_kept_after_a_lock_and_listed_without_its_password() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let id: NodeId = vault.save_login(None, &mail("Zebra-Quartz-81-Lamp"))?;
        vault.lock()?;
        assert!(vault.logins().is_err());
        vault.unlock(PASSWORD)?;
        let listed: Vec<LoginSummary> = vault.logins()?;
        assert_eq!(listed.len(), 1);
        assert_eq!((listed[0].title.as_str(), listed[0].weak), ("Mail", false));
        assert!(!serde_json::to_string(&listed)?.contains("Zebra"));
        let password: Secret = vault.login_field(&id, LoginField::Password)?;
        assert_eq!(password.as_str(), "Zebra-Quartz-81-Lamp");
        assert_eq!(vault.nodes()?, []);
        Ok(())
    }

    #[test]
    fn a_changed_password_goes_to_the_history_and_leaves_two_records() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let id: NodeId = vault.save_login(None, &mail("first"))?;
        for password in ["second", "second", "third"] {
            vault.save_login(Some(&id), &change(&[(LoginField::Password, password)]))?;
        }
        let past: Vec<PastPassword> = vault.past_passwords(&id)?;
        let past: Vec<&str> = past.iter().map(|past| past.password.as_str()).collect();
        assert_eq!(past, ["second", "first"]);
        // The one before stays until the new one had time to reach the other devices.
        assert_eq!(vault.records(RecordKind::Login)?.len(), 2);
        vault.delete_login(&id)?;
        assert_eq!(vault.records(RecordKind::Login)?.len(), 0);
        Ok(())
    }

    #[test]
    fn what_two_devices_changed_apart_is_all_kept() -> TestResult {
        let id: NodeId = NodeId::generate()?;
        let mut base: Login = Login::new(id);
        base.apply(&mail("old"), 1);
        let (mut one, mut two): (Login, Login) = (base.clone(), base);
        one.apply(&mail("from one"), 10);
        two.apply(
            &change(&[
                (LoginField::Password, "from two"),
                (LoginField::Username, "new name"),
            ]),
            20,
        );
        let mut forth: Login = one.clone();
        forth.merge(two.clone());
        two.merge(one);
        assert_eq!(forth, two);
        assert_eq!(forth.text(LoginField::Password), "from two");
        assert_eq!(forth.text(LoginField::Username), "new name");
        let past: Vec<&str> = forth.past.iter().map(|past| past.value.as_str()).collect();
        assert_eq!(past, ["from one", "old"]);
        Ok(())
    }

    #[test]
    fn weak_and_reused_passwords_are_told() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        vault.save_login(None, &mail("password1"))?;
        vault.save_login(None, &mail("password1"))?;
        vault.save_login(None, &change(&[(LoginField::Title, "Empty")]))?;
        let told: Vec<(bool, bool)> = vault
            .logins()?
            .iter()
            .filter(|login| login.holds.contains(&LoginField::Password))
            .map(|login| (login.weak, login.reused))
            .collect();
        assert_eq!(told, [(true, true), (true, true)]);
        Ok(())
    }

    #[test]
    fn an_import_twice_adds_each_login_once() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let changes: [LoginChange; 3] = [mail("a"), mail("b"), mail("a")];
        assert_eq!(vault.import_logins(&changes)?, 2);
        assert_eq!(vault.import_logins(&changes)?, 0);
        assert_eq!(vault.logins()?.len(), 2);
        Ok(())
    }

    #[test]
    fn a_deleted_login_is_gone_and_one_without_a_name_is_refused() -> TestResult {
        let scratch: ScratchDir = ScratchDir::new()?;
        let vault: Vault = new_vault(&scratch)?;
        let id: NodeId = vault.save_login(None, &mail("a"))?;
        vault.delete_login(&id)?;
        assert_eq!(vault.logins()?, []);
        assert!(vault.login_field(&id, LoginField::Password).is_err());
        assert!(vault.delete_login(&id).is_err());
        let unnamed: [LoginChange; 2] = [change(&[(LoginField::Title, " ")]), LoginChange::new()];
        for change in &unnamed {
            assert!(vault.save_login(None, change).is_err());
        }
        Ok(())
    }
}
