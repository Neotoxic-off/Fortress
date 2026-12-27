//! What the app shows of the sync: kept in memory only, since the vault was put on the network.

use std::collections::HashMap;
use std::iter::Sum;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use fortress_core::oplog::DeviceId;
use serde::{Deserialize, Serialize};

/// The last complete sync with a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LastSync {
    pub at: SystemTime,
    /// The bytes went through a relay, which is slow for large files.
    pub relayed: bool,
}

/// Files on their way to a device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Transfer {
    /// Files known not to be there yet.
    pub files_left: u64,
    /// Encrypted bytes of the files to fetch, counted since the last time none were left.
    pub bytes_total: u64,
    /// Those of them that are not there yet.
    pub bytes_left: u64,
}

/// Saturating: another device tells some of the numbers.
impl Sum for Transfer {
    fn sum<I: Iterator<Item = Self>>(transfers: I) -> Self {
        transfers.fold(Self::default(), |sum, transfer| Self {
            files_left: sum.files_left.saturating_add(transfer.files_left),
            bytes_total: sum.bytes_total.saturating_add(transfer.bytes_total),
            bytes_left: sum.bytes_left.saturating_add(transfer.bytes_left),
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    /// Grows each time changes or a file arrive: what the app shows is then out of date.
    pub arrivals: u64,
    pub receiving: Transfer,
    /// What each device that fetches files from this one said it still waits for.
    pub sending: HashMap<DeviceId, Transfer>,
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

    pub fn file_arrived(&self) {
        let mut progress = self.progress();
        progress.receiving.files_left = progress.receiving.files_left.saturating_sub(1);
        progress.arrivals += 1;
    }

    /// Starts a fetch of `files`, `left` bytes in all. What came before a lost connection stays
    /// counted, so the progress shown does not go back to nothing.
    pub fn to_fetch(&self, files: u64, left: u64) {
        let receiving: &mut Transfer = &mut self.progress().receiving;
        let done: u64 = match receiving.bytes_left {
            0 => 0,
            before => receiving.bytes_total - before,
        };
        *receiving = Transfer {
            files_left: files,
            bytes_total: done + left,
            bytes_left: left,
        };
    }

    pub fn bytes_arrived(&self, count: u64) {
        let receiving: &mut Transfer = &mut self.progress().receiving;
        receiving.bytes_left = receiving.bytes_left.saturating_sub(count);
    }

    /// Notes what `device` says it still waits for from this one.
    pub fn sending(&self, device: &DeviceId, transfer: Transfer) {
        let sending = &mut self.progress().sending;
        if transfer.files_left == 0 {
            sending.remove(device);
            return;
        }
        let bytes_left: u64 = transfer.bytes_left.min(transfer.bytes_total);
        sending.insert(
            device.clone(),
            Transfer {
                bytes_left,
                ..transfer
            },
        );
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

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(tracker: &Tracker) -> (u64, u64) {
        let receiving: Transfer = tracker.read().receiving;
        (receiving.bytes_total, receiving.bytes_left)
    }

    #[test]
    fn a_sum_of_transfers_stops_at_the_most_a_number_holds() {
        let huge: Transfer = Transfer {
            files_left: 1,
            bytes_total: u64::MAX,
            bytes_left: 5,
        };
        let sum: Transfer = [huge, huge].into_iter().sum();
        assert_eq!(
            sum,
            Transfer {
                files_left: 2,
                bytes_total: u64::MAX,
                bytes_left: 10,
            }
        );
    }

    #[test]
    fn a_fetch_that_starts_again_keeps_what_arrived_counted() {
        let tracker: Tracker = Tracker::default();
        tracker.to_fetch(1, 100);
        tracker.bytes_arrived(40);
        tracker.to_fetch(1, 60);
        assert_eq!(bytes(&tracker), (100, 60));
    }

    #[test]
    fn a_fetch_after_a_whole_one_counts_from_nothing() {
        let tracker: Tracker = Tracker::default();
        tracker.to_fetch(1, 100);
        tracker.bytes_arrived(101);
        assert_eq!(bytes(&tracker), (100, 0));
        tracker.to_fetch(1, 30);
        assert_eq!(bytes(&tracker), (30, 30));
    }
}
