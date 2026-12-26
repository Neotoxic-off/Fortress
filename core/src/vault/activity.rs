//! What people did in a shared folder, for its people to read.

use std::collections::BTreeMap;

use serde::Serialize;

use super::exchange::{parsed, whole_logs};
use super::log_session::{entries_of, roster_of};
use super::stamped::milliseconds;
use super::{Vault, VaultError};
use crate::oplog::{Action, DeviceId, Entry, Event, Log, Roster, Subject, activity};

/// Most deeds told: the page lists them all at once.
const MOST_DEEDS: usize = 200;

/// Something a person did in a shared folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Deed {
    /// What the person calls themself; `None` before they said so.
    pub who: Option<String>,
    pub is_me: bool,
    pub action: Action,
    /// The first item it was done to, or the person; `None` when it has no name here.
    pub subject: Option<String>,
    pub count: usize,
    /// Milliseconds since the epoch.
    pub at: u64,
}

fn deed(event: Event, roster: &Roster, own: &DeviceId) -> Deed {
    Deed {
        who: roster.told_name(&event.device),
        is_me: event.device == *own,
        action: event.action,
        subject: match event.subject {
            Subject::Named(name) => Some(name).filter(|name| !name.is_empty()),
            Subject::Person(device) => roster.told_name(&device),
        },
        count: event.count,
        at: event.at,
    }
}

impl Vault {
    /// The last things done in the open shared folder, newest first.
    pub fn activity(&self) -> Result<Vec<Deed>, VaultError> {
        let now: u64 = milliseconds()?;
        self.while_syncable(|log, key, _| {
            if !log.origin().is_shared {
                return Err(VaultError::Rejected(
                    "That is not a shared folder.".to_owned(),
                ));
            }
            let logs: BTreeMap<DeviceId, Log> = parsed(whole_logs(log, key)?);
            let entries: Vec<Entry> = logs
                .iter()
                .flat_map(|(device, log)| entries_of(device, log))
                .collect();
            let (roster, own): (Roster, DeviceId) =
                (roster_of(log.origin(), &logs), log.device_id());
            Ok(activity(log.origin(), &entries, now, MOST_DEEDS)
                .into_iter()
                .map(|event| deed(event, &roster, &own))
                .collect())
        })
    }
}
