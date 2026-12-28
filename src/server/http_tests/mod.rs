//! The HTTP security boundary, exercised through a real listener on 127.0.0.1
//! with raw HTTP/1.1, the way any local process could reach it.

use std::error::Error;
use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{
    Announced, AppState, Hello, LocalNetwork, NearbyPc, PickMode, Picker, Platform, SESSION_COOKIE,
    Settings, Updater, VaultGuards, router,
};
use crate::explorer::tests::{EXE, FakeRegistry};
use crate::grants::{GrantKind, Grants};
use crate::handoff::Handoffs;
use crate::secrets::SecretClipboard;
use crate::update::current_version;
use crate::update::tests::{EXECUTABLE, FakeSource, public_keys};
use fortress_core::config::{ConfigStore, Preferences};
use fortress_core::index::Node;
use fortress_core::testing::{FAST_KDF, PASSWORD, RecordedMemory, ScratchDir};
use fortress_core::vault::{KeyMemory, Vault};

mod auto_lock;
mod boundary;
mod devices;
mod explorer;
mod files;
mod folders;
mod logins;
mod marks;
mod nodes;
mod preferences;
mod reauth;
mod recent;
mod rekey;
mod session;
mod share;
mod showing;
mod transfer;
mod update;
mod upgrade;

type Fallible<T> = Result<T, Box<dyn Error>>;

const TOKEN: &str = "0123456789abcdef0123456789abcdef";
const POLL_INTERVAL: Duration = Duration::from_millis(20);
const MAX_POLLS: u32 = 250;
const SOCKET_TIMEOUT: Duration = Duration::from_secs(10);
const DEVICE_NAME: &str = "STUDIO-PC";
const ONE_DRIVE: &str = r"C:\Users\me\OneDrive";
/// The program an update replaces, and the newer release the fake GitHub offers.
const PROGRAM: &str = "fortress.exe";
const RUNNING_PROGRAM: &[u8] = b"the running fortress.exe";
const NEWER_RELEASE: &str = "v99.0.0";

/// One request; every field is sent as is, so tests can forge any of them.
struct Call {
    method: &'static str,
    path: String,
    host: String,
    cookie: Option<String>,
    range: Option<&'static str>,
    json: Option<Value>,
}

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn parse(raw: &[u8]) -> Fallible<Self> {
        let end: usize = raw
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .ok_or("the response has no header end")?;
        let head: &str = std::str::from_utf8(&raw[..end])?;
        let mut lines: std::str::Split<'_, &str> = head.split("\r\n");
        let status: u16 = lines
            .next()
            .and_then(|line| line.split(' ').nth(1))
            .ok_or("the response has no status line")?
            .parse()?;
        let headers: Vec<(String, String)> = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_owned()))
            .collect();
        Ok(Self {
            status,
            headers,
            body: raw[end + 4..].to_vec(),
        })
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn json<T: DeserializeOwned>(&self) -> Fallible<T> {
        Ok(serde_json::from_slice(&self.body)?)
    }
}

#[derive(Deserialize)]
struct Progress {
    running: bool,
}

/// Windows Hello as a test sets it: whether it is set up, and whether the user passes it.
#[derive(Default)]
struct FakeHello {
    available: AtomicBool,
    verifies: AtomicBool,
}

impl Hello for FakeHello {
    fn available(&self) -> bool {
        self.available.load(Ordering::SeqCst)
    }

    fn verify(&self, _: &str) -> anyhow::Result<bool> {
        Ok(self.verifies.load(Ordering::SeqCst))
    }
}

/// Picks nothing: tests grant paths themselves.
struct FakePicker;

impl Picker for FakePicker {
    fn pick(&self, _: PickMode) -> anyhow::Result<Vec<PathBuf>> {
        Ok(Vec::new())
    }
}

/// Holds what was copied last; the number of a copy is how many there were.
#[derive(Default)]
struct FakeClipboard(Mutex<(u32, Option<String>)>);

impl FakeClipboard {
    fn text(&self) -> Fallible<Option<String>> {
        Ok(self.0.lock().map_err(|_| "poisoned")?.1.clone())
    }
}

impl SecretClipboard for FakeClipboard {
    fn copy(&self, text: &str) -> anyhow::Result<u32> {
        let mut held = self.0.lock().map_err(|_| anyhow::anyhow!("poisoned"))?;
        *held = (held.0 + 1, Some(text.to_owned()));
        Ok(held.0)
    }

    fn clear(&self, copied: u32) -> anyhow::Result<()> {
        let mut held = self.0.lock().map_err(|_| anyhow::anyhow!("poisoned"))?;
        if held.0 == copied {
            held.1 = None;
        }
        Ok(())
    }
}

/// A local network of one PC, which finds what it announces itself.
#[derive(Default)]
struct FakeNetwork(Arc<Mutex<Vec<NearbyPc>>>);

/// Takes its PC off the network once dropped.
struct FakeAnnounced(Arc<Mutex<Vec<NearbyPc>>>);

impl Drop for FakeAnnounced {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

impl LocalNetwork for FakeNetwork {
    fn announce(&self, name: &str, code: &str) -> anyhow::Result<Announced> {
        let (name, code): (String, String) = (name.to_owned(), code.to_owned());
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(NearbyPc { name, code });
        Ok(Box::new(FakeAnnounced(Arc::clone(&self.0))))
    }

    fn find(&self) -> anyhow::Result<Vec<NearbyPc>> {
        Ok(self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }
}

/// A clock and an input idle time the test moves; reads go through a poisoned lock too.
#[derive(Clone)]
struct FakeTime {
    now: Arc<Mutex<Instant>>,
    input_idle: Arc<Mutex<Option<Duration>>>,
}

impl FakeTime {
    fn new() -> Self {
        Self {
            now: Arc::new(Mutex::new(Instant::now())),
            input_idle: Arc::new(Mutex::new(Some(Duration::ZERO))),
        }
    }

    fn now(&self) -> Instant {
        *self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn advance(&self, by: Duration) {
        *self.now.lock().unwrap_or_else(PoisonError::into_inner) += by;
    }

    fn input_idle(&self) -> Option<Duration> {
        *self
            .input_idle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn set_input_idle(&self, idle: Option<Duration>) {
        *self
            .input_idle
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = idle;
    }
}

enum VaultState {
    Missing,
    Locked,
    Unlocked,
}

struct Server {
    addr: SocketAddr,
    protections: Arc<Mutex<Vec<bool>>>,
    grants: Grants,
    handoffs: Handoffs,
    registry: FakeRegistry,
    default_location: PathBuf,
    scratch: ScratchDir,
    state: AppState,
    hello: Arc<FakeHello>,
    clipboard: Arc<FakeClipboard>,
    time: FakeTime,
    key_memory: Arc<RecordedMemory>,
}

impl Server {
    async fn start(vault: VaultState) -> Fallible<Self> {
        Self::start_with(vault, false, Platform::Windows).await
    }

    async fn start_with(
        vault: VaultState,
        menu_is_off: bool,
        platform: Platform,
    ) -> Fallible<Self> {
        let scratch: ScratchDir = ScratchDir::new()?;
        let default_location: PathBuf = scratch.0.join("Documents");
        fs::create_dir_all(&default_location)?;
        let vault_path: Option<PathBuf> = match vault {
            VaultState::Missing => None,
            VaultState::Locked | VaultState::Unlocked => {
                let path: PathBuf = scratch.0.join("vault");
                Vault::new(path.clone(), FAST_KDF).create(PASSWORD)?;
                Some(path)
            }
        };
        fs::write(scratch.0.join(PROGRAM), RUNNING_PROGRAM)?;
        let listener: tokio::net::TcpListener =
            tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let addr: SocketAddr = listener.local_addr()?;
        let grants: Grants = Grants::default();
        let (handoffs, registry): (Handoffs, FakeRegistry) =
            (Handoffs::default(), FakeRegistry::default());
        let protections: Arc<Mutex<Vec<bool>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded: Arc<Mutex<Vec<bool>>> = Arc::clone(&protections);
        let clipboard: Arc<FakeClipboard> = Arc::default();
        let (hello, time): (Arc<FakeHello>, FakeTime) = (Arc::default(), FakeTime::new());
        let key_memory: Arc<RecordedMemory> = Arc::default();
        let (clock, idle): (FakeTime, FakeTime) = (time.clone(), time.clone());
        let state: AppState = AppState::new(Settings {
            token: TOKEN.to_owned(),
            host: addr.to_string(),
            config: ConfigStore::new(scratch.0.join("config.json")),
            default_location: default_location.clone(),
            kdf: FAST_KDF,
            devices_folder: scratch.0.join("devices"),
            vault_guards: VaultGuards {
                device_protector: None,
                key_memory: Some(Arc::clone(&key_memory) as Arc<dyn KeyMemory>),
                generations_folder: Some(scratch.0.join("generations")),
                device_name: Some(DEVICE_NAME.to_owned()),
            },
            platform,
            picker: Arc::new(FakePicker),
            vault_path,
            preferences: Preferences::default(),
            grants: grants.clone(),
            handoffs: handoffs.clone(),
            explorer_menu: registry.menu(EXE),
            menu_is_off,
            // Records even through a poisoned lock; `protections()` then fails the test.
            protect_window: Box::new(move |protected| {
                recorded
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(protected);
            }),
            one_drive_folders: vec![ONE_DRIVE.to_owned()],
            recent_folder: Some(scratch.0.join("Recent")),
            webview_folder: scratch.0.join("WebView2"),
            updater: Updater::new(
                Box::new(FakeSource::offering(NEWER_RELEASE, EXECUTABLE)),
                public_keys().to_vec(),
                current_version()?,
                scratch.0.join(PROGRAM),
            ),
            input_idle: Box::new(move || idle.input_idle()),
            clock: Box::new(move || clock.now()),
            hello: Arc::clone(&hello) as Arc<dyn Hello>,
            clipboard: Arc::clone(&clipboard) as Arc<dyn SecretClipboard>,
            network: Arc::new(FakeNetwork::default()),
            fixed_relays: Some(fortress_sync::Relays::Loopback),
        });
        tokio::spawn(axum::serve(listener, router(state.clone())).into_future());
        let server: Server = Self {
            addr,
            protections,
            grants,
            handoffs,
            registry,
            default_location,
            scratch,
            state,
            hello,
            clipboard,
            time,
            key_memory,
        };
        if matches!(vault, VaultState::Unlocked) {
            let reply: Reply = server
                .post("/api/unlock", json!({ "password": PASSWORD }))
                .await?;
            if reply.status != 204 {
                return Err(format!("unlock answered {}", reply.status).into());
            }
        }
        Ok(server)
    }

    /// A request as the app's own window sends it: its Host and its session cookie.
    fn call(&self, method: &'static str, path: &str) -> Call {
        Call {
            method,
            path: path.to_owned(),
            host: self.addr.to_string(),
            cookie: Some(TOKEN.to_owned()),
            range: None,
            json: None,
        }
    }

    async fn send(&self, call: Call) -> Fallible<Reply> {
        let Call {
            method,
            path,
            host,
            cookie,
            range,
            json,
        }: Call = call;
        let body: String = json.as_ref().map_or_default(Value::to_string);
        let headers: String = [
            Some(format!("Host: {host}")),
            cookie.map(|token| format!("Cookie: {SESSION_COOKIE}={token}")),
            range.map(|range| format!("Range: {range}")),
            json.map(|_| "Content-Type: application/json".to_owned()),
            Some(format!("Content-Length: {}", body.len())),
            Some("Connection: close".to_owned()),
        ]
        .into_iter()
        .flatten()
        .map(|line| line + "\r\n")
        .collect();
        self.send_raw(format!("{method} {path} HTTP/1.1\r\n{headers}\r\n{body}"))
            .await
    }

    /// Sends `request` byte for byte, so a test can forge what `Call` cannot.
    async fn send_raw(&self, request: String) -> Fallible<Reply> {
        let addr: SocketAddr = self.addr;
        // A blocking socket on a worker thread leaves the runtime free to serve it.
        let raw: Vec<u8> = tokio::task::spawn_blocking(move || -> std::io::Result<Vec<u8>> {
            let mut stream: TcpStream = TcpStream::connect(addr)?;
            stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
            stream.write_all(request.as_bytes())?;
            let mut raw: Vec<u8> = Vec::new();
            stream.read_to_end(&mut raw)?;
            Ok(raw)
        })
        .await??;
        Reply::parse(&raw)
    }

    async fn put(&self, path: &str, json: Value) -> Fallible<Reply> {
        self.send(Call {
            json: Some(json),
            ..self.call("PUT", path)
        })
        .await
    }

    /// Confirms it is the user with the password, as the re-auth dialog does.
    async fn confirm(&self) -> Fallible<()> {
        let reply: Reply = self
            .post("/api/reauth", json!({ "password": PASSWORD }))
            .await?;
        if reply.status != 204 {
            return Err(format!("the confirmation answered {}", reply.status).into());
        }
        Ok(())
    }

    /// A crash dump as `WebView2` writes it into this server's user data folder.
    fn crash_dump(&self) -> Fallible<PathBuf> {
        let reports: PathBuf = self.scratch.0.join(r"WebView2\EBWebView\Crashpad\reports");
        fs::create_dir_all(&reports)?;
        let dump: PathBuf = reports.join("page.dmp");
        fs::write(&dump, b"decrypted pixels")?;
        Ok(dump)
    }

    fn protections(&self) -> Fallible<Vec<bool>> {
        Ok(self
            .protections
            .lock()
            .map_err(|_| "protection log poisoned")?
            .clone())
    }

    async fn get(&self, path: &str) -> Fallible<Reply> {
        self.send(self.call("GET", path)).await
    }

    async fn post(&self, path: &str, json: Value) -> Fallible<Reply> {
        self.send(Call {
            json: Some(json),
            ..self.call("POST", path)
        })
        .await
    }

    /// A file outside the vault, as the user would have on disk.
    fn original(&self, name: &str, content: &[u8]) -> Fallible<PathBuf> {
        let folder: PathBuf = self.scratch.0.join("outside");
        fs::create_dir_all(&folder)?;
        let path: PathBuf = folder.join(name);
        fs::write(&path, content)?;
        Ok(path)
    }

    async fn import(&self, path: &Path) -> Fallible<Reply> {
        self.post(
            "/api/import",
            json!({ "paths": [path.display().to_string()] }),
        )
        .await
    }

    /// Polls an import or export progress endpoint until its run ends.
    async fn wait_until_done(&self, path: &str) -> Fallible<()> {
        for _ in 0..MAX_POLLS {
            let progress: Progress = self.get(path).await?.json()?;
            if !progress.running {
                return Ok(());
            }
            tokio::task::spawn_blocking(|| std::thread::sleep(POLL_INTERVAL)).await?;
        }
        Err(format!("{path} did not finish").into())
    }

    async fn wait_for_import(&self) -> Fallible<()> {
        self.wait_until_done("/api/import").await
    }

    /// An empty folder outside the vault, as the user would pick to export to.
    fn export_folder(&self) -> Fallible<PathBuf> {
        let folder: PathBuf = self.scratch.0.join("Desktop");
        fs::create_dir_all(&folder)?;
        Ok(folder)
    }

    /// Exports as the user does: confirmed first.
    async fn export(&self, node: &Node, destination: &Path) -> Fallible<Reply> {
        self.confirm().await?;
        let body: Value = json!({ "ids": [node.id.as_str()], "destination": destination.display().to_string(), "cleanPhotos": true });
        self.post("/api/export", body).await
    }

    /// A well-formed request from a process that never got the session cookie.
    fn anonymous_post(&self, path: &str) -> Call {
        Call {
            cookie: None,
            json: Some(json!({ "ids": [] })),
            ..self.call("POST", path)
        }
    }

    async fn trash(&self, node: &Node) -> Fallible<Reply> {
        self.post("/api/trash", json!({ "ids": [node.id.as_str()] }))
            .await
    }

    async fn nodes(&self) -> Fallible<Vec<Node>> {
        self.get("/api/nodes").await?.json()
    }

    /// Imports a file the way a drop on the window does and returns its node.
    async fn store(&self, name: &str, content: &[u8]) -> Fallible<Node> {
        let path: PathBuf = self.original(name, content)?;
        self.grants.allow(GrantKind::Import, [path.clone()])?;
        let reply: Reply = self.import(&path).await?;
        if reply.status != 200 {
            return Err(format!("import answered {}", reply.status).into());
        }
        self.wait_for_import().await?;
        self.nodes()
            .await?
            .into_iter()
            .find(|node| node.name == name)
            .ok_or_else(|| format!("{name} is not in the vault").into())
    }
}
