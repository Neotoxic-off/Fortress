//! What the app shows of the sync: kept in memory only, since the vault was put on the network.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use fortress_core::oplog::DeviceId;

/// The last complete sync with a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LastSync {
    pub at: SystemTime,
    /// The bytes went through a relay, which is slow for large files.
    pub relayed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    /// Grows each time changes or a file arrive: what the app shows is then out of date.
    pub arrivals: u64,
    /// Files known not to be here yet.
    pub files_left: usize,
    /// Fetches under way.
    pub fetching: usize,
    pub last_syncs: HashMap<DeviceId, LastSync>,
}

#[derive(Default)]
pub(crate) struct Tracker(Mutex<Progress>);

impl Tracker {
    fn progress(&self) -> MutexGuard<'_, Progress> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn read(&self) -> Progress {
        self.progress().clone()
    }

    pub fn arrived(&self) {
        self.progress().arrivals += 1;
    }

    pub fn files_left(&self, count: usize) {
        self.progress().files_left = count;
    }

    pub fn synced(&self, device: &DeviceId, relayed: bool) {
        let at: SystemTime = SystemTime::now();
        self.progress()
            .last_syncs
            .insert(device.clone(), LastSync { at, relayed });
    }
}

/// Counts a fetch as under way until dropped.
pub(crate) struct Fetching(Arc<Tracker>);

impl Fetching {
    pub fn begin(tracker: &Arc<Tracker>) -> Self {
        tracker.progress().fetching += 1;
        Self(Arc::clone(tracker))
    }
}

impl Drop for Fetching {
    fn drop(&mut self) {
        self.0.progress().fetching -= 1;
    }
}
