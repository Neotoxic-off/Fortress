//! Keeping a secret's memory out of the page file. Windows locks whole pages, and does not count
//! locks: releasing a range unlocks every page it touches, whatever else lies there.

use std::io;
use std::ops::Range;
use std::ptr;

use windows::Win32::System::Memory::{VirtualLock, VirtualUnlock};

/// Keeps the pages holding the addresses in `region` in RAM until `release`.
pub fn keep_in_ram(region: &Range<usize>) -> io::Result<()> {
    if region.is_empty() {
        return Ok(());
    }
    // SAFETY: VirtualLock reads and writes no memory: it pins the pages of the range, and fails
    // on addresses the process has not committed.
    unsafe { VirtualLock(ptr::with_exposed_provenance(region.start), region.len()) }?;
    Ok(())
}

/// Lets Windows page out the pages `keep_in_ram` kept, once the secret there is wiped.
pub fn release(region: &Range<usize>) -> io::Result<()> {
    if region.is_empty() {
        return Ok(());
    }
    // SAFETY: as for VirtualLock: no memory is accessed, a range not locked is an error.
    unsafe { VirtualUnlock(ptr::with_exposed_provenance(region.start), region.len()) }?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_in_ram_then_release_unlocks_once() -> io::Result<()> {
        let secret: Box<[u8; 64]> = Box::new([7; 64]);
        let start: usize = secret.as_ptr().expose_provenance();
        let region: Range<usize> = start..start + secret.len();
        keep_in_ram(&region)?;
        release(&region)?;
        assert!(release(&region).is_err());
        Ok(())
    }

    #[test]
    fn an_empty_region_is_left_alone() -> io::Result<()> {
        keep_in_ram(&(0..0))?;
        release(&(0..0))
    }

    #[test]
    fn keep_in_ram_of_addresses_the_process_does_not_have_fails() {
        assert!(keep_in_ram(&(16..32)).is_err());
    }
}
