//! Copying a secret so it stays on this PC for a short while: Windows keeps it out of the
//! clipboard history and off the user's other devices, and it can be taken back.

use std::io;
use std::ptr;
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
};
use windows::core::{PCWSTR, w};
use zeroize::Zeroizing;

const UNICODE_TEXT: u32 = 13;
/// Another program may hold the clipboard for a moment.
const OPEN_TRIES: u32 = 20;
const OPEN_PAUSE: Duration = Duration::from_millis(25);
/// Each says no to one keeper of copies: the ones that watch the clipboard, the history of
/// Windows, and the sync with other devices.
const KEPT_OUT: [PCWSTR; 3] = [
    w!("ExcludeClipboardContentFromMonitorProcessing"),
    w!("CanIncludeInClipboardHistory"),
    w!("CanUploadToCloudClipboard"),
];

/// A window nobody sees: the clipboard only takes data from one.
struct Owner(HWND);

impl Owner {
    fn new() -> io::Result<Self> {
        // SAFETY: the class is one Windows always has, and every other argument may be empty.
        let window: HWND = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }?;
        Ok(Self(window))
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        // SAFETY: the window was made by this thread and is destroyed once.
        if let Err(error) = unsafe { DestroyWindow(self.0) } {
            eprintln!("fortress: the clipboard window stayed: {error}");
        }
    }
}

/// The clipboard, held from every other program until dropped.
struct Clipboard {
    _owner: Owner,
}

impl Clipboard {
    fn open() -> io::Result<Self> {
        let owner: Owner = Owner::new()?;
        let mut tries: u32 = 1;
        loop {
            // SAFETY: the window lives as long as the clipboard is open.
            match unsafe { OpenClipboard(Some(owner.0)) } {
                Ok(()) => return Ok(Self { _owner: owner }),
                Err(error) if tries == OPEN_TRIES => return Err(error.into()),
                Err(_) => thread::sleep(OPEN_PAUSE),
            }
            tries += 1;
        }
    }

    fn clear(_open: &Self) -> io::Result<()> {
        // SAFETY: this thread has the clipboard open.
        Ok(unsafe { EmptyClipboard() }?)
    }

    fn set(_open: &Self, format: u32, bytes: &[u8]) -> io::Result<()> {
        let memory: HGLOBAL = movable(bytes)?;
        // SAFETY: this thread has the clipboard open; the memory is movable, as asked, and
        // belongs to Windows once the call succeeds.
        let set: windows::core::Result<HANDLE> =
            unsafe { SetClipboardData(format, Some(HANDLE(memory.0))) };
        if let Err(error) = set {
            // SAFETY: the call failed, so the memory is still this function's to free.
            unsafe { GlobalFree(Some(memory)) }?;
            return Err(error.into());
        }
        Ok(())
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        // SAFETY: this thread opened the clipboard and closes it once.
        if let Err(error) = unsafe { CloseClipboard() } {
            eprintln!("fortress: the clipboard was not closed: {error}");
        }
    }
}

/// A copy of `bytes` in memory the clipboard can take.
fn movable(bytes: &[u8]) -> io::Result<HGLOBAL> {
    // SAFETY: a plain allocation, whose failure is an error.
    let memory: HGLOBAL = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) }?;
    // SAFETY: the memory was just allocated and is locked once.
    let place: *mut u8 = unsafe { GlobalLock(memory) }.cast::<u8>();
    if place.is_null() {
        let error: io::Error = io::Error::last_os_error();
        // SAFETY: nothing else knows this memory.
        unsafe { GlobalFree(Some(memory)) }?;
        return Err(error);
    }
    // SAFETY: the memory holds `bytes.len()` bytes, nothing else points at it, and the two
    // cannot overlap.
    unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), place, bytes.len()) };
    // SAFETY: the memory is locked, once. The last unlock reports "no error" as a failure.
    if let Err(error) = unsafe { GlobalUnlock(memory) }
        && error.code().is_err()
    {
        return Err(error.into());
    }
    Ok(memory)
}

/// Copies `text` and returns the number Windows gives this state of the clipboard.
pub fn copy_secret(text: &str) -> io::Result<u32> {
    let mut bytes: Zeroizing<Vec<u8>> = Zeroizing::new(Vec::with_capacity(text.len() * 2 + 2));
    for unit in text.encode_utf16().chain([0]) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    let clipboard: Clipboard = Clipboard::open()?;
    Clipboard::clear(&clipboard)?;
    // First, so the text is never there without them.
    for name in KEPT_OUT {
        // SAFETY: the name is a constant string.
        let format: u32 = unsafe { RegisterClipboardFormatW(name) };
        if format == 0 {
            return Err(io::Error::last_os_error());
        }
        Clipboard::set(&clipboard, format, &0_u32.to_le_bytes())?;
    }
    Clipboard::set(&clipboard, UNICODE_TEXT, &bytes)?;
    drop(clipboard);
    Ok(sequence())
}

/// Empties the clipboard when it still holds what `copy_secret` put there; anything copied since
/// stays.
pub fn clear_secret(copied: u32) -> io::Result<()> {
    let clipboard: Clipboard = Clipboard::open()?;
    // Read while no other program can copy anything.
    if sequence() != copied {
        return Ok(());
    }
    Clipboard::clear(&clipboard)
}

fn sequence() -> u32 {
    // SAFETY: the call takes nothing and only reads a counter.
    unsafe { GetClipboardSequenceNumber() }
}
