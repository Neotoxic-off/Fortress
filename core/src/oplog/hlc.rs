//! Hybrid logical clocks: wall-clock milliseconds and a counter, so every stamp a device makes
//! is later than every stamp it made or saw before, even when device clocks disagree.

use serde::{Deserialize, Serialize};

/// How far past this device's own clock a received stamp may be. A later one is refused, so a
/// device whose clock is set ahead cannot win every concurrent change.
pub const MAX_DRIFT_MILLIS: u64 = 5 * 60 * 1000;

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct Hlc {
    pub millis: u64,
    pub counter: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ClockError {
    /// A received stamp is further ahead of this clock than `MAX_DRIFT_MILLIS`.
    TooFarAhead,
    /// No later stamp exists.
    Exhausted,
}

impl std::fmt::Display for ClockError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::TooFarAhead => "a change is dated too far past this device's clock",
            Self::Exhausted => "no later date can be given to a change",
        })
    }
}

impl std::error::Error for ClockError {}

impl Hlc {
    /// The stamp of a local change made at wall time `now`, after `self`, the latest stamp this
    /// device made or saw.
    pub fn tick(self, now: u64) -> Result<Self, ClockError> {
        if now > self.millis {
            return Ok(Self {
                millis: now,
                counter: 0,
            });
        }
        // A stamp received with its counter at the end must not stop the changes made here.
        let (millis, counter): (u64, u32) = match self.counter.checked_add(1) {
            Some(counter) => (self.millis, counter),
            None => (self.millis.checked_add(1).ok_or(ClockError::Exhausted)?, 0),
        };
        Ok(Self { millis, counter })
    }

    /// The latest stamp once `remote` has been seen at wall time `now`.
    pub fn observe(self, remote: Self, now: u64) -> Result<Self, ClockError> {
        if remote.millis > now.saturating_add(MAX_DRIFT_MILLIS) {
            return Err(ClockError::TooFarAhead);
        }
        Ok(self.max(remote))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn at(millis: u64, counter: u32) -> Hlc {
        Hlc { millis, counter }
    }

    #[test]
    fn tick_follows_a_clock_that_moves_forward() {
        assert_eq!(at(100, 4).tick(150), Ok(at(150, 0)));
    }

    #[test]
    fn tick_counts_up_when_the_clock_stands_still_or_goes_back() {
        assert_eq!(at(100, 4).tick(100), Ok(at(100, 5)));
        assert_eq!(at(100, 4).tick(20), Ok(at(100, 5)));
    }

    #[test]
    fn tick_of_a_full_counter_goes_on_in_the_next_millisecond_until_there_is_none() {
        assert_eq!(at(100, u32::MAX).tick(100), Ok(at(101, 0)));
        assert_eq!(at(u64::MAX, u32::MAX).tick(100), Err(ClockError::Exhausted));
    }

    #[test]
    fn observe_keeps_the_later_stamp_so_the_next_tick_comes_after_it() {
        let seen: Result<Hlc, ClockError> = at(100, 0).observe(at(200, 3), 150);
        assert_eq!(seen, Ok(at(200, 3)));
        assert_eq!(seen.and_then(|clock| clock.tick(150)), Ok(at(200, 4)));
    }

    #[test]
    fn observe_accepts_a_stamp_exactly_at_the_drift_limit_and_refuses_one_past_it() {
        let now: u64 = 1_000;
        let limit: u64 = now + MAX_DRIFT_MILLIS;
        assert_eq!(at(0, 0).observe(at(limit, 0), now), Ok(at(limit, 0)));
        assert_eq!(
            at(0, 0).observe(at(limit + 1, 0), now),
            Err(ClockError::TooFarAhead)
        );
    }
}
