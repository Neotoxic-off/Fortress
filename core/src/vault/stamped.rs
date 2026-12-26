//! A value with the time it was set, so what two devices changed apart merges the same on both.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use serde::{Deserialize, Deserializer, Serialize};

use super::VaultError;

/// The year 2200. A later time, from a broken or hostile device, would win for ever: it counts as
/// the oldest instead, the same on every device.
const LAST_TIME: u64 = 7_258_118_400_000;

fn believable<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    let at: u64 = u64::deserialize(deserializer)?;
    Ok(if at > LAST_TIME { 0 } else { at })
}

/// The time comes first: the greater of two is the latest, and of two set at the same time every
/// device keeps the same one.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) struct Stamped<T> {
    /// Milliseconds since the Unix epoch.
    #[serde(deserialize_with = "believable")]
    pub at: u64,
    pub value: T,
}

impl<T: Ord> Stamped<T> {
    /// Sets the value now, or right after the one before when that was set by a clock ahead.
    pub fn set(slot: &mut Option<Self>, value: T, now: u64) {
        let after: u64 = slot.as_ref().map_or(0, |last| last.at.saturating_add(1));
        *slot = Some(Self {
            at: now.max(after),
            value,
        });
    }
}

pub(super) fn milliseconds() -> Result<u64, VaultError> {
    let elapsed: Duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("the system clock is set before 1970")?;
    Ok(u64::try_from(elapsed.as_millis()).context("the system clock is far in the future")?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_too_far_ahead_counts_as_the_oldest() -> Result<(), serde_json::Error> {
        for (at, read) in [
            (5, 5),
            (LAST_TIME, LAST_TIME),
            (LAST_TIME + 1, 0),
            (u64::MAX, 0),
        ] {
            let stamped: Stamped<bool> =
                serde_json::from_str(&format!("{{\"at\":{at},\"value\":true}}"))?;
            assert_eq!(stamped.at, read);
        }
        Ok(())
    }

    #[test]
    fn a_value_set_by_a_clock_ahead_can_still_be_changed() {
        let mut slot: Option<Stamped<u8>> = Some(Stamped { at: 100, value: 9 });
        Stamped::set(&mut slot, 1, 50);
        assert_eq!(slot, Some(Stamped { at: 101, value: 1 }));
    }
}
