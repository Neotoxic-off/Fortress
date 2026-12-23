//! Telling when the user leaves: the session locks (Win+L), switches to another user or a remote
//! disconnect, logs off, or the PC is about to sleep or hibernate.

use std::io;
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::RegisterSuspendResumeNotification;
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DispatchMessageW, GetMessageW,
    MSG, PBT_APMSUSPEND, RegisterClassW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_ENDSESSION,
    WM_POWERBROADCAST, WM_WTSSESSION_CHANGE, WNDCLASSW, WTS_CONSOLE_DISCONNECT,
    WTS_REMOTE_DISCONNECT, WTS_SESSION_LOCK, WTS_SESSION_LOGOFF,
};
use windows::core::{PCWSTR, w};

const CLASS: PCWSTR = w!("FortressSessionWatch");

/// Why the user is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEvent {
    Locked,
    /// Another user took the console, or a remote session disconnected.
    SwitchedAway,
    LoggingOff,
    /// The PC is about to sleep or hibernate; it waits for the handler to return, a short while.
    Suspending,
}

type Handler = Box<dyn Fn(SessionEvent) + Send + Sync>;

/// One watch per process: the window procedure has no other way to reach the handler.
static HANDLER: OnceLock<Handler> = OnceLock::new();

/// Calls `handler` on a thread of its own each time the user leaves, for the life of the process.
/// The handler runs before Windows goes on, so it may lock what must be locked first.
pub fn watch(handler: impl Fn(SessionEvent) + Send + Sync + 'static) -> io::Result<()> {
    HANDLER
        .set(Box::new(handler))
        .map_err(|_| io::Error::new(io::ErrorKind::AlreadyExists, "the session is watched"))?;
    let (ready, started): (Sender<io::Result<()>>, Receiver<io::Result<()>>) = mpsc::channel();
    thread::Builder::new()
        .name("session watch".to_owned())
        .spawn(move || run(&ready))?;
    started.recv().map_err(io::Error::other)?
}

/// Opens the hidden window, says whether that worked, then delivers its messages until exit.
fn run(ready: &Sender<io::Result<()>>) {
    let opened: io::Result<()> = open_window();
    let failed: bool = opened.is_err();
    if ready.send(opened).is_err() || failed {
        return;
    }
    deliver_messages();
}

/// A hidden top-level window: suspend and session notices are not sent to message-only ones.
fn open_window() -> io::Result<()> {
    // SAFETY: a null name asks for this executable's own module, which needs no release.
    let instance: HINSTANCE = unsafe { GetModuleHandleW(PCWSTR::null()) }?.into();
    let class: WNDCLASSW = WNDCLASSW {
        lpfnWndProc: Some(window_procedure),
        hInstance: instance,
        lpszClassName: CLASS,
        ..WNDCLASSW::default()
    };
    // SAFETY: `class` is fully set and its name is a static wide string.
    if unsafe { RegisterClassW(&raw const class) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the class is registered above; the window has no parent, menu or creation data.
    let window: HWND = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            CLASS,
            w!("Fortress"),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )
    }?;
    // SAFETY: `window` is a live window of this thread, kept for the life of the process.
    unsafe { WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION) }?;
    // Modern Standby PCs announce sleep only to windows registered for it. The registration
    // lasts as long as the window: the process.
    // SAFETY: as above; a window handle is what DEVICE_NOTIFY_WINDOW_HANDLE asks for.
    unsafe { RegisterSuspendResumeNotification(HANDLE(window.0), DEVICE_NOTIFY_WINDOW_HANDLE) }?;
    Ok(())
}

fn deliver_messages() {
    let mut message: MSG = MSG::default();
    // SAFETY: `message` is a valid place to write; no window filter takes every message of this
    // thread. The loop ends on WM_QUIT (0) or an error (-1).
    while unsafe { GetMessageW(&raw mut message, None, 0, 0) }.0 > 0 {
        // SAFETY: `message` was just filled by GetMessageW.
        unsafe { DispatchMessageW(&raw const message) };
    }
}

extern "system" fn window_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let event: Option<SessionEvent> = u32::try_from(wparam.0)
        .ok()
        .and_then(|detail| session_event(message, detail));
    if let Some(event) = event {
        if let Some(handler) = HANDLER.get() {
            handler(event);
        }
        if message == WM_POWERBROADCAST {
            return LRESULT(1);
        }
    }
    // SAFETY: passes on the message exactly as Windows delivered it.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

/// The event a window message announces; `detail` is its WPARAM.
fn session_event(message: u32, detail: u32) -> Option<SessionEvent> {
    match message {
        WM_ENDSESSION if detail != 0 => Some(SessionEvent::LoggingOff),
        WM_POWERBROADCAST if detail == PBT_APMSUSPEND => Some(SessionEvent::Suspending),
        WM_WTSSESSION_CHANGE => match detail {
            WTS_SESSION_LOCK => Some(SessionEvent::Locked),
            WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT => Some(SessionEvent::SwitchedAway),
            WTS_SESSION_LOGOFF => Some(SessionEvent::LoggingOff),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, SendMessageW};

    static SEEN: Mutex<Vec<SessionEvent>> = Mutex::new(Vec::new());

    #[test]
    fn session_event_reads_each_way_of_leaving_and_ignores_the_rest() {
        use windows::Win32::UI::WindowsAndMessaging::{
            PBT_APMRESUMEAUTOMATIC, WM_CLOSE, WTS_SESSION_UNLOCK,
        };
        assert_eq!(
            [
                session_event(WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK),
                session_event(WM_WTSSESSION_CHANGE, WTS_CONSOLE_DISCONNECT),
                session_event(WM_WTSSESSION_CHANGE, WTS_REMOTE_DISCONNECT),
                session_event(WM_WTSSESSION_CHANGE, WTS_SESSION_LOGOFF),
                session_event(WM_POWERBROADCAST, PBT_APMSUSPEND),
                session_event(WM_ENDSESSION, 1),
                session_event(WM_ENDSESSION, 0),
                session_event(WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK),
                session_event(WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC),
                session_event(WM_CLOSE, WTS_SESSION_LOCK),
            ],
            [
                Some(SessionEvent::Locked),
                Some(SessionEvent::SwitchedAway),
                Some(SessionEvent::SwitchedAway),
                Some(SessionEvent::LoggingOff),
                Some(SessionEvent::Suspending),
                Some(SessionEvent::LoggingOff),
                None,
                None,
                None,
                None,
            ]
        );
    }

    #[test]
    fn watch_calls_the_handler_from_its_window_and_only_once_per_process()
    -> Result<(), Box<dyn std::error::Error>> {
        watch(|event| {
            if let Ok(mut seen) = SEEN.lock() {
                seen.push(event);
            }
        })?;
        let second: io::Result<()> = watch(|_| {});
        // SAFETY: the class name is a static wide string; no window title is matched.
        let window: HWND = unsafe { FindWindowW(CLASS, PCWSTR::null()) }?;
        let lock: WPARAM = WPARAM(usize::try_from(WTS_SESSION_LOCK)?);
        // SAFETY: `window` is the watch's live window; SendMessageW waits until it is handled.
        unsafe { SendMessageW(window, WM_WTSSESSION_CHANGE, Some(lock), None) };
        assert!(matches!(second, Err(ref error) if error.kind() == io::ErrorKind::AlreadyExists));
        assert_eq!(
            SEEN.lock().map_err(|_| "poisoned")?.as_slice(),
            [SessionEvent::Locked]
        );
        Ok(())
    }
}
