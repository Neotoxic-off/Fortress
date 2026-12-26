//! Announcing a service on the local network, and finding who announces it, with the DNS-SD of
//! Windows. Its own service speaks for the program, on the port Windows leaves open to it, so no
//! firewall rule is needed; what a program announced goes when it ends.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use std::{ptr, slice};

use windows::Win32::Foundation::DNS_REQUEST_PENDING;
use windows::Win32::NetworkManagement::Dns::{
    DNS_QUERY_REQUEST_VERSION1, DNS_RECORDW, DNS_SERVICE_BROWSE_REQUEST,
    DNS_SERVICE_BROWSE_REQUEST_0, DNS_SERVICE_CANCEL, DNS_SERVICE_INSTANCE,
    DNS_SERVICE_REGISTER_REQUEST, DNS_SERVICE_RESOLVE_REQUEST, DNS_TYPE_PTR, DnsFree,
    DnsFreeRecordList, DnsServiceBrowse, DnsServiceBrowseCancel, DnsServiceConstructInstance,
    DnsServiceDeRegister, DnsServiceFreeInstance, DnsServiceRegister, DnsServiceResolve,
    DnsServiceResolveCancel,
};
use windows::Win32::System::SystemInformation::{ComputerNameDnsHostname, GetComputerNameExW};
use windows::core::{HSTRING, PCWSTR, PWSTR};

/// For Windows to start or stop an announcement.
const REGISTER_WAIT: Duration = Duration::from_secs(5);
/// Once something was found: for the others to be heard too.
const QUIET: Duration = Duration::from_millis(400);
/// Names looked into in one search, however many a hostile network announces.
const MOST_NAMES: usize = 16;
/// A label of DNS is 63 characters at most.
const MOST_HOST_CHARS: usize = 64;

/// What an announcement says, by key.
pub type Properties = BTreeMap<String, String>;

enum Event {
    /// An announcement started or stopped, with this status.
    Registered(u32),
    /// Something of this name is announced.
    Found(String),
    Resolved(Properties),
}

/// Who waits for the callbacks of Windows. They get a number, never an address, so one that comes
/// late finds no one rather than freed memory.
static LISTENERS: Mutex<BTreeMap<usize, Sender<Event>>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicUsize = AtomicUsize::new(1);

fn listeners() -> MutexGuard<'static, BTreeMap<usize, Sender<Event>>> {
    LISTENERS.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Listener {
    number: usize,
    events: Receiver<Event>,
}

impl Listener {
    fn new() -> Self {
        let (sender, events): (Sender<Event>, Receiver<Event>) = mpsc::channel();
        let number: usize = NEXT.fetch_add(1, Ordering::Relaxed);
        listeners().insert(number, sender);
        Self { number, events }
    }

    const fn context(&self) -> *mut c_void {
        ptr::without_provenance_mut(self.number)
    }

    /// Waits until the announcement of `request` started or stopped.
    fn registered(&self, request: Box<DNS_SERVICE_REGISTER_REQUEST>) -> io::Result<()> {
        if let Ok(Event::Registered(status)) = self.events.recv_timeout(REGISTER_WAIT) {
            return check(status);
        }
        // Windows may still read it: better lost than freed.
        Box::leak(request);
        Err(io::ErrorKind::TimedOut.into())
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        listeners().remove(&self.number);
    }
}

fn tell(context: *const c_void, event: Event) {
    if let Some(listener) = listeners().get(&context.addr()) {
        // The listener may be leaving.
        let _gone: Result<(), _> = listener.send(event);
    }
}

fn check(status: u32) -> io::Result<()> {
    match i32::try_from(status) {
        Ok(0 | DNS_REQUEST_PENDING) => Ok(()),
        Ok(code) => Err(io::Error::from_raw_os_error(code)),
        Err(error) => Err(io::Error::other(error)),
    }
}

/// The text at `text`, which is null or a string that ends with a zero.
fn read(text: PWSTR) -> Option<String> {
    if text.is_null() {
        return None;
    }
    // SAFETY: Windows gave this pointer in a callback, as a string that ends with a zero, and
    // frees it only once the callback says so.
    unsafe { text.to_string() }.ok()
}

unsafe extern "system" fn on_registered(
    status: u32,
    context: *const c_void,
    instance: *const DNS_SERVICE_INSTANCE,
) {
    if !instance.is_null() {
        // SAFETY: Windows hands this copy of the instance to the callback, which must free it.
        unsafe { DnsServiceFreeInstance(instance) };
    }
    tell(context, Event::Registered(status));
}

unsafe extern "system" fn on_browsed(
    _status: u32,
    context: *const c_void,
    records: *const DNS_RECORDW,
) {
    let mut next: *const DNS_RECORDW = records;
    // SAFETY: `next` is null or a record of the list Windows gave, whole until it is freed below.
    while let Some(record) = unsafe { next.as_ref() } {
        // No time to live: it says goodbye.
        if record.wType == DNS_TYPE_PTR.0 && record.dwTtl > 0 {
            // SAFETY: a record of type PTR holds the PTR member of the union.
            let name: PWSTR = unsafe { record.Data.PTR.pNameHost };
            if let Some(name) = read(name) {
                tell(context, Event::Found(name));
            }
        }
        next = record.pNext;
    }
    if !records.is_null() {
        // SAFETY: the callback owns the list, which nothing reads any more.
        unsafe { DnsFree(Some(records.cast()), DnsFreeRecordList) };
    }
}

unsafe extern "system" fn on_resolved(
    _status: u32,
    context: *const c_void,
    instance: *const DNS_SERVICE_INSTANCE,
) {
    // SAFETY: `instance` is null or an instance Windows gave, whole until it is freed below.
    let Some(found) = (unsafe { instance.as_ref() }) else {
        return;
    };
    let count: usize = usize::try_from(found.dwPropertyCount).unwrap_or(0);
    let mut properties: Properties = Properties::new();
    if count > 0 && !found.keys.is_null() && !found.values.is_null() {
        // SAFETY: `keys` holds `count` pointers, whole until the instance is freed below.
        let keys: &[PWSTR] = unsafe { slice::from_raw_parts(found.keys, count) };
        // SAFETY: `values` holds as many, as long.
        let values: &[PWSTR] = unsafe { slice::from_raw_parts(found.values, count) };
        for (key, value) in keys.iter().zip(values) {
            if let (Some(key), Some(value)) = (read(*key), read(*value)) {
                properties.insert(key, value);
            }
        }
    }
    // SAFETY: the callback owns the instance, which nothing reads any more.
    unsafe { DnsServiceFreeInstance(instance) };
    tell(context, Event::Resolved(properties));
}

/// Something announced on the local network, until dropped.
pub struct Announcement {
    /// The address of an instance this owns; a number, so an announcement may change thread.
    instance: usize,
}

impl Announcement {
    fn request(&self, listener: &Listener) -> DNS_SERVICE_REGISTER_REQUEST {
        DNS_SERVICE_REGISTER_REQUEST {
            Version: DNS_QUERY_REQUEST_VERSION1.0,
            pServiceInstance: ptr::with_exposed_provenance_mut(self.instance),
            pRegisterCompletionCallback: Some(on_registered),
            pQueryContext: listener.context(),
            ..Default::default()
        }
    }
}

impl Drop for Announcement {
    fn drop(&mut self) {
        let listener: Listener = Listener::new();
        let request: Box<DNS_SERVICE_REGISTER_REQUEST> = Box::new(self.request(&listener));
        let instance: *mut DNS_SERVICE_INSTANCE = request.pServiceInstance;
        // SAFETY: `request` and its instance live until Windows said that it is done with them.
        let status: u32 = unsafe { DnsServiceDeRegister(&raw const *request, None) };
        // Windows may still read the instance when it did not answer: better lost than freed.
        if check(status).is_ok() && listener.registered(request).is_ok() {
            // SAFETY: `announce` made this instance, and nothing else uses it any more.
            unsafe { DnsServiceFreeInstance(instance) };
        }
    }
}

/// The name this PC answers to on the network, which may be longer than the one Windows shows.
fn host_name() -> io::Result<String> {
    let mut name: [u16; MOST_HOST_CHARS] = [0; MOST_HOST_CHARS];
    let mut length: u32 = u32::try_from(name.len()).map_err(io::Error::other)?;
    // SAFETY: `name` holds `length` characters, both only used during the call.
    unsafe {
        GetComputerNameExW(
            ComputerNameDnsHostname,
            Some(PWSTR(name.as_mut_ptr())),
            &raw mut length,
        )
    }?;
    let length: usize = usize::try_from(length).map_err(io::Error::other)?;
    Ok(String::from_utf16_lossy(&name[..length]))
}

/// Announces `name`, one label, as a `service` of this PC such as `_name._udp.local`.
/// A key and its value take at most 254 bytes together.
pub fn announce(
    service: &str,
    name: &str,
    port: u16,
    properties: &Properties,
) -> io::Result<Announcement> {
    let full_name: HSTRING = format!("{name}.{service}").into();
    let host: HSTRING = format!("{}.local", host_name()?).into();
    let keys: Vec<HSTRING> = properties.keys().map(HSTRING::from).collect();
    let values: Vec<HSTRING> = properties.values().map(HSTRING::from).collect();
    let pointers = |texts: &[HSTRING]| -> Vec<PCWSTR> {
        texts.iter().map(|text| PCWSTR(text.as_ptr())).collect()
    };
    let (key_pointers, value_pointers): (Vec<PCWSTR>, Vec<PCWSTR>) =
        (pointers(&keys), pointers(&values));
    // SAFETY: the strings and both lists, each of the length given, live across the call, which
    // copies them.
    let instance: *mut DNS_SERVICE_INSTANCE = unsafe {
        DnsServiceConstructInstance(
            &full_name,
            &host,
            None,
            None,
            port,
            0,
            0,
            u32::try_from(properties.len()).map_err(io::Error::other)?,
            key_pointers.as_ptr(),
            value_pointers.as_ptr(),
        )
    };
    if instance.is_null() {
        return Err(io::Error::last_os_error());
    }
    let announcement: Announcement = Announcement {
        instance: instance.expose_provenance(),
    };
    let listener: Listener = Listener::new();
    let request: Box<DNS_SERVICE_REGISTER_REQUEST> = Box::new(announcement.request(&listener));
    // SAFETY: `request` lives until Windows answered, its instance as long as the announcement.
    check(unsafe { DnsServiceRegister(&raw const *request, None) })?;
    listener.registered(request)?;
    Ok(announcement)
}

/// A search under way; dropping it stops it.
struct Browse(Box<DNS_SERVICE_CANCEL>);

impl Browse {
    fn start(service: &HSTRING, listener: &Listener) -> io::Result<Self> {
        let request: DNS_SERVICE_BROWSE_REQUEST = DNS_SERVICE_BROWSE_REQUEST {
            Version: DNS_QUERY_REQUEST_VERSION1.0,
            InterfaceIndex: 0,
            QueryName: PCWSTR(service.as_ptr()),
            Anonymous: DNS_SERVICE_BROWSE_REQUEST_0 {
                pBrowseCallback: Some(on_browsed),
            },
            pQueryContext: listener.context(),
        };
        let mut cancel: Box<DNS_SERVICE_CANCEL> = Box::default();
        // SAFETY: `service` outlives the search (`find`), and `cancel` stays where it is.
        let status: i32 = unsafe { DnsServiceBrowse(&raw const request, &raw mut *cancel) };
        check(status.cast_unsigned())?;
        Ok(Self(cancel))
    }
}

impl Drop for Browse {
    fn drop(&mut self) {
        // SAFETY: the handle comes from the search that started, stopped here once.
        unsafe { DnsServiceBrowseCancel(&raw const *self.0) };
    }
}

/// A name being looked into; dropping it stops that.
struct Resolve {
    cancel: Box<DNS_SERVICE_CANCEL>,
    _name: HSTRING,
}

impl Resolve {
    fn start(name: &str, listener: &Listener) -> io::Result<Self> {
        let name: HSTRING = name.into();
        let request: DNS_SERVICE_RESOLVE_REQUEST = DNS_SERVICE_RESOLVE_REQUEST {
            Version: DNS_QUERY_REQUEST_VERSION1.0,
            InterfaceIndex: 0,
            QueryName: PWSTR(name.as_ptr().cast_mut()),
            pResolveCompletionCallback: Some(on_resolved),
            pQueryContext: listener.context(),
        };
        let mut cancel: Box<DNS_SERVICE_CANCEL> = Box::default();
        // SAFETY: the name, which Windows only reads, and `cancel` live as long as the request.
        let status: i32 = unsafe { DnsServiceResolve(&raw const request, &raw mut *cancel) };
        check(status.cast_unsigned())?;
        Ok(Self {
            cancel,
            _name: name,
        })
    }
}

impl Drop for Resolve {
    fn drop(&mut self) {
        // SAFETY: the handle comes from the request that started; one that ended is not found.
        unsafe { DnsServiceResolveCancel(&raw const *self.cancel) };
    }
}

/// What is announced as a `service` on the local network. It waits up to `patience` for the first
/// answer, and a moment for the others.
pub fn find(service: &str, patience: Duration) -> io::Result<Vec<Properties>> {
    let service: HSTRING = service.into();
    let listener: Listener = Listener::new();
    let mut names: BTreeSet<String> = BTreeSet::new();
    let mut resolves: Vec<Resolve> = Vec::new();
    let mut found: Vec<Properties> = Vec::new();
    let _browse: Browse = Browse::start(&service, &listener)?;
    let until: Instant = Instant::now() + patience;
    loop {
        let left: Duration = until.saturating_duration_since(Instant::now());
        let all_heard: bool = !found.is_empty() && found.len() >= names.len();
        let wait: Duration = if all_heard { left.min(QUIET) } else { left };
        match listener.events.recv_timeout(wait) {
            Ok(Event::Found(name)) if names.len() < MOST_NAMES && !names.contains(&name) => {
                // A name Windows cannot look into must not hide the others.
                resolves.extend(Resolve::start(&name, &listener));
                names.insert(name);
            }
            Ok(Event::Resolved(properties)) if !found.contains(&properties) => {
                found.push(properties);
            }
            // Answers may never stop coming.
            Ok(_) if !left.is_zero() => {}
            _ => return Ok(found),
        }
    }
}
