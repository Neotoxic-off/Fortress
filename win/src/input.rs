//! How long the user has left keyboard, mouse and touch alone, in the whole Windows session.

use std::io;
use std::time::Duration;

use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

/// The time since the last input Windows received in this session, in any program.
pub fn idle_time() -> io::Result<Duration> {
    let mut info: LASTINPUTINFO = LASTINPUTINFO {
        cbSize: u32::try_from(size_of::<LASTINPUTINFO>()).map_err(io::Error::other)?,
        dwTime: 0,
    };
    // SAFETY: `info` is a valid LASTINPUTINFO with `cbSize` set, as the call requires.
    if !unsafe { GetLastInputInfo(&raw mut info) }.as_bool() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: GetTickCount only reads the system clock.
    let now: u32 = unsafe { GetTickCount() };
    Ok(elapsed(now, info.dwTime))
}

/// Both are milliseconds since boot that wrap around every 49.7 days.
fn elapsed(now: u32, then: u32) -> Duration {
    Duration::from_millis(u64::from(now.wrapping_sub(then)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_counts_across_the_wrap_of_the_tick_count() {
        assert_eq!(
            [
                elapsed(5_000, 2_000),
                elapsed(1_000, u32::MAX - 999),
                elapsed(7, 7)
            ],
            [
                Duration::from_secs(3),
                Duration::from_secs(2),
                Duration::ZERO
            ]
        );
    }

    #[test]
    fn idle_time_reads_the_session_input_clock() -> io::Result<()> {
        assert!(idle_time()? < Duration::from_millis(u64::from(u32::MAX)));
        Ok(())
    }
}
