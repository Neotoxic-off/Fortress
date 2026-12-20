//! The HTTP security boundary, exercised through a real listener on 127.0.0.1
//! with raw HTTP/1.1, the way any local process could reach it.

use std::error::Error;
use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{AppState, SESSION_COOKIE, Settings, router};
use crate::config::{ConfigStore, Preferences, Theme, vault_root};
use crate::grants::{GrantKind, Grants};
use crate::index::Node;
use crate::vault::Vault;
use crate::vault::tests::{FAST_KDF, PASSWORD, ScratchDir, TestResult};
#[cfg(windows)]
use crate::vault::tests::{SHARE_READ, hold_open};

type Fallible<T> = Result<T, Box<dyn Error>>;

const TOKEN: &str = "0123456789abcdef0123456789abcdef";
const POLL_INTERVAL: Duration = Duration::from_millis(20);
const MAX_POLLS: u32 = 250;
const SOCKET_TIMEOUT: Duration = Duration::from_secs(10);
const ONE_DRIVE: &str = r"C:\Users\me\OneDrive";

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
        let end = raw
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .ok_or("the response has no header end")?;
        let head = std::str::from_utf8(&raw[..end])?;
        let mut lines = head.split("\r\n");
        let status = lines
            .next()
            .and_then(|line| line.split(' ').nth(1))
            .ok_or("the response has no status line")?
            .parse()?;
        let headers = lines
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

enum VaultState {
    Missing,
    Locked,
    Unlocked,
}

struct Server {
    addr: SocketAddr,
    protections: Arc<Mutex<Vec<bool>>>,
    grants: Grants,
    default_location: PathBuf,
    scratch: ScratchDir,
    state: AppState,
}

impl Server {
    async fn start(vault: VaultState) -> Fallible<Self> {
        let scratch = ScratchDir::new()?;
        let default_location = scratch.0.join("Documents");
        fs::create_dir_all(&default_location)?;
        let vault_path = match vault {
            VaultState::Missing => None,
            VaultState::Locked | VaultState::Unlocked => {
                let path = scratch.0.join("vault");
                Vault::new(path.clone(), FAST_KDF).create(PASSWORD)?;
                Some(path)
            }
        };
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let addr = listener.local_addr()?;
        let grants = Grants::default();
        let protections = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&protections);
        let state = AppState::new(Settings {
            token: TOKEN.to_owned(),
            host: addr.to_string(),
            config: ConfigStore::new(scratch.0.join("config.json")),
            default_location: default_location.clone(),
            kdf: FAST_KDF,
            vault_path,
            preferences: Preferences::default(),
            grants: grants.clone(),
            // Records even through a poisoned lock; `protections()` then fails the test.
            protect_window: Box::new(move |protected| {
                recorded
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(protected);
            }),
            one_drive_folders: vec![ONE_DRIVE.to_owned()],
        });
        tokio::spawn(axum::serve(listener, router(state.clone())).into_future());
        let server = Self {
            addr,
            protections,
            grants,
            default_location,
            scratch,
            state,
        };
        if matches!(vault, VaultState::Unlocked) {
            let reply = server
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
        } = call;
        let body = json.as_ref().map(Value::to_string).unwrap_or_default();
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
        let request = format!("{method} {path} HTTP/1.1\r\n{headers}\r\n{body}");
        let addr = self.addr;
        // A blocking socket on a worker thread leaves the runtime free to serve it.
        let raw = tokio::task::spawn_blocking(move || -> std::io::Result<Vec<u8>> {
            let mut stream = TcpStream::connect(addr)?;
            stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
            stream.write_all(request.as_bytes())?;
            let mut raw = Vec::new();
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
        let folder = self.scratch.0.join("outside");
        fs::create_dir_all(&folder)?;
        let path = folder.join(name);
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
        let folder = self.scratch.0.join("Desktop");
        fs::create_dir_all(&folder)?;
        Ok(folder)
    }

    async fn export(&self, node: &Node, destination: &Path) -> Fallible<Reply> {
        let body =
            json!({ "ids": [node.id.as_str()], "destination": destination.display().to_string() });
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
        let path = self.original(name, content)?;
        self.grants.allow(GrantKind::Import, [path.clone()])?;
        let reply = self.import(&path).await?;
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

#[tokio::test]
async fn request_without_a_cookie_is_unauthorized() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let reply = server
        .send(Call {
            cookie: None,
            ..server.call("GET", "/api/status")
        })
        .await?;
    assert_eq!(reply.status, 401);
    Ok(())
}

#[tokio::test]
async fn rejected_request_is_never_cached_or_sniffed() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let reply = server
        .send(Call {
            cookie: None,
            ..server.call("GET", "/api/status")
        })
        .await?;
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));
    Ok(())
}

#[tokio::test]
async fn request_with_a_wrong_cookie_is_unauthorized() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let reply = server
        .send(Call {
            cookie: Some("0".repeat(TOKEN.len())),
            ..server.call("GET", "/api/status")
        })
        .await?;
    assert_eq!(reply.status, 401);
    Ok(())
}

#[tokio::test]
async fn request_with_a_foreign_host_is_forbidden_even_with_the_cookie() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let reply = server
        .send(Call {
            host: "evil.example".to_owned(),
            ..server.call("GET", "/api/status")
        })
        .await?;
    assert_eq!(reply.status, 403);
    Ok(())
}

#[tokio::test]
async fn request_with_cookie_and_host_succeeds_and_is_never_cached_or_sniffed() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let reply = server.get("/api/status").await?;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));
    Ok(())
}

#[tokio::test]
async fn launch_with_a_wrong_token_is_unauthorized_and_sets_no_cookie() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let reply = server
        .send(Call {
            cookie: None,
            ..server.call("GET", "/launch?token=wrong")
        })
        .await?;
    assert_eq!(reply.status, 401);
    assert_eq!(reply.header("set-cookie"), None);
    Ok(())
}

#[tokio::test]
async fn launch_with_the_token_redirects_home_with_a_strict_http_only_cookie() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let reply = server
        .send(Call {
            cookie: None,
            ..server.call("GET", &format!("/launch?token={TOKEN}"))
        })
        .await?;
    let cookie = reply.header("set-cookie").unwrap_or_default();
    assert_eq!(reply.status, 303);
    assert_eq!(reply.header("location"), Some("/"));
    assert!(cookie.contains("HttpOnly"), "{cookie}");
    assert!(cookie.contains("SameSite=Strict"), "{cookie}");
    Ok(())
}

#[tokio::test]
async fn setup_in_a_location_never_picked_is_rejected_and_creates_nothing() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let location = server.scratch.0.join("elsewhere");
    let reply = server
        .post(
            "/api/setup",
            json!({ "location": location.display().to_string(), "password": PASSWORD }),
        )
        .await?;
    assert_eq!(reply.status, 400);
    assert!(!location.exists());
    Ok(())
}

#[tokio::test]
async fn setup_in_the_default_location_creates_the_vault_there() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let reply = server
        .post(
            "/api/setup",
            json!({
                "location": server.default_location.display().to_string(),
                "password": PASSWORD,
            }),
        )
        .await?;
    assert_eq!(reply.status, 200);
    assert!(Vault::exists_at(&vault_root(&server.default_location)));
    Ok(())
}

#[tokio::test]
async fn import_of_a_path_never_granted_is_rejected_and_keeps_the_original() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let path = server.original("secret.txt", b"keep me")?;
    let reply = server.import(&path).await?;
    assert_eq!(reply.status, 400);
    assert!(path.exists());
    Ok(())
}

#[tokio::test]
async fn import_of_a_path_granted_only_as_a_location_is_rejected() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let path = server.original("folder.txt", b"keep me")?;
    server.grants.allow(GrantKind::Location, [path.clone()])?;
    let reply = server.import(&path).await?;
    assert_eq!(reply.status, 400);
    assert!(path.exists());
    Ok(())
}

#[tokio::test]
async fn import_of_a_granted_path_moves_it_into_the_vault() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let path = server.original("photo.txt", b"moved")?;
    server.grants.allow(GrantKind::Import, [path.clone()])?;
    let reply = server.import(&path).await?;
    server.wait_for_import().await?;
    let names: Vec<String> = server
        .nodes()
        .await?
        .into_iter()
        .map(|node| node.name)
        .collect();
    assert_eq!(reply.status, 200);
    assert!(!path.exists());
    assert_eq!(names, ["photo.txt"]);
    Ok(())
}

#[tokio::test]
async fn import_while_locked_is_refused_with_locked() -> TestResult {
    let server = Server::start(VaultState::Locked).await?;
    let path = server.original("photo.txt", b"stays")?;
    server.grants.allow(GrantKind::Import, [path.clone()])?;
    let reply = server.import(&path).await?;
    assert_eq!(reply.status, 423);
    assert!(path.exists());
    Ok(())
}

#[tokio::test]
async fn lock_during_an_import_is_refused_and_keeps_the_vault_unlocked() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    server.state.0.importer.mark_running()?;
    let reply = server.send(server.call("POST", "/api/lock")).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.json::<Value>()?["error"],
        "Wait for the import to finish first."
    );
    assert_eq!(server.get("/api/nodes").await?.status, 200);
    Ok(())
}

#[tokio::test]
async fn file_with_a_range_returns_exactly_those_bytes() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let node = server.store("notes.txt", b"hello world").await?;
    let reply = server
        .send(Call {
            range: Some("bytes=0-3"),
            ..server.call("GET", &format!("/api/files/{}", node.id.as_str()))
        })
        .await?;
    assert_eq!(reply.status, 206);
    assert_eq!(reply.header("content-range"), Some("bytes 0-3/11"));
    assert_eq!(reply.body, b"hell");
    Ok(())
}

#[tokio::test]
async fn stored_html_is_served_as_sandboxed_plain_text() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let node = server
        .store("page.html", b"<script>alert(1)</script>")
        .await?;
    let reply = server
        .get(&format!("/api/files/{}", node.id.as_str()))
        .await?;
    let policy = reply.header("content-security-policy").unwrap_or_default();
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.header("content-type"),
        Some("text/plain; charset=utf-8")
    );
    assert!(policy.contains("sandbox"), "{policy}");
    Ok(())
}

#[tokio::test]
async fn stored_pdf_is_served_as_pdf_that_only_the_page_may_frame() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let node = server.store("report.pdf", b"%PDF-1.7").await?;
    let reply = server
        .get(&format!("/api/files/{}", node.id.as_str()))
        .await?;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("content-type"), Some("application/pdf"));
    assert_eq!(
        reply.header("content-security-policy"),
        Some("frame-ancestors 'self'")
    );
    assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(reply.header("content-disposition"), None);
    Ok(())
}

#[tokio::test]
async fn index_page_may_frame_its_own_files_but_cannot_be_framed() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let reply = server.get("/").await?;
    let policy = reply.header("content-security-policy").unwrap_or_default();
    assert!(policy.contains("frame-src 'self'"), "{policy}");
    assert!(policy.contains("frame-ancestors 'none'"), "{policy}");
    Ok(())
}

#[tokio::test]
async fn script_with_an_unknown_name_is_not_found() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    assert_eq!(server.get("/js/missing.js").await?.status, 404);
    Ok(())
}

#[tokio::test]
async fn script_name_climbing_out_of_the_folder_is_not_found() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    assert_eq!(server.get("/js/..%2Findex.html").await?.status, 404);
    assert_eq!(server.get("/js/../index.html").await?.status, 404);
    Ok(())
}

#[tokio::test]
async fn malformed_node_ids_are_refused_without_a_server_error() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let uppercase = server
        .get("/api/files/0123456789ABCDEF0123456789ABCDEF")
        .await?;
    let climbing = server.get("/api/thumbs/..%2F..%2Fvault.json").await?;
    assert!(
        matches!(uppercase.status, 400 | 404),
        "{}",
        uppercase.status
    );
    assert!(matches!(climbing.status, 400 | 404), "{}", climbing.status);
    Ok(())
}

#[tokio::test]
async fn preferences_before_any_vault_are_the_defaults() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let reply = server.get("/api/preferences").await?;
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.json::<Value>()?,
        json!({
            "theme": "graphite",
            "viewMode": "grid",
            "contentProtection": true,
            "sort": { "key": "name", "direction": "ascending" },
            "autoLockMinutes": 5
        })
    );
    Ok(())
}

#[tokio::test]
async fn preferences_put_are_saved_served_and_applied_to_the_window() -> TestResult {
    let server = Server::start(VaultState::Locked).await?;
    let wanted = json!({
        "theme": "midnight",
        "viewMode": "list",
        "contentProtection": false,
        "sort": { "key": "size", "direction": "descending" },
        "autoLockMinutes": 15
    });
    let reply = server.put("/api/preferences", wanted.clone()).await?;
    let saved = ConfigStore::new(server.scratch.0.join("config.json"))
        .load()?
        .ok_or("no config")?;
    assert_eq!(reply.status, 200);
    assert_eq!(
        server.get("/api/preferences").await?.json::<Value>()?,
        wanted
    );
    assert_eq!(saved.preferences.theme, Theme::Midnight);
    assert_eq!(server.protections()?, [false]);
    Ok(())
}

#[tokio::test]
async fn preferences_with_an_unknown_value_are_refused_and_change_nothing() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let bad = json!({
        "theme": "neon",
        "viewMode": "grid",
        "contentProtection": true,
        "sort": { "key": "name", "direction": "ascending" },
        "autoLockMinutes": 5
    });
    let reply = server.put("/api/preferences", bad).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        server.get("/api/preferences").await?.json::<Value>()?["theme"],
        "graphite"
    );
    assert_eq!(server.protections()?, Vec::<bool>::new());
    Ok(())
}

#[tokio::test]
async fn preferences_with_a_missing_field_are_refused() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let reply = server
        .put("/api/preferences", json!({ "theme": "rose" }))
        .await?;
    assert_eq!(reply.status, 400);
    Ok(())
}

#[tokio::test]
async fn preferences_without_a_cookie_are_unauthorized() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let read = server
        .send(Call {
            cookie: None,
            ..server.call("GET", "/api/preferences")
        })
        .await?;
    let write = server
        .send(Call {
            cookie: None,
            json: Some(json!({
                "theme": "rose",
                "viewMode": "grid",
                "contentProtection": false,
                "sort": { "key": "name", "direction": "ascending" },
                "autoLockMinutes": 5
            })),
            ..server.call("PUT", "/api/preferences")
        })
        .await?;
    assert_eq!(read.status, 401);
    assert_eq!(write.status, 401);
    assert_eq!(server.protections()?, Vec::<bool>::new());
    Ok(())
}

#[tokio::test]
async fn index_page_carries_the_saved_theme() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let before = String::from_utf8(server.get("/").await?.body)?;
    let wanted = json!({
        "theme": "sage",
        "viewMode": "grid",
        "contentProtection": true,
        "sort": { "key": "name", "direction": "ascending" },
        "autoLockMinutes": 5
    });
    server.put("/api/preferences", wanted).await?;
    let after = String::from_utf8(server.get("/").await?.body)?;
    assert!(before.contains("<html lang=\"en\" data-theme=\"graphite\">"));
    assert!(after.contains("<html lang=\"en\" data-theme=\"sage\">"));
    Ok(())
}

#[tokio::test]
async fn setup_keeps_the_saved_preferences() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let wanted = json!({
        "theme": "rose",
        "viewMode": "list",
        "contentProtection": true,
        "sort": { "key": "name", "direction": "ascending" },
        "autoLockMinutes": 5
    });
    server.put("/api/preferences", wanted).await?;
    server
        .post(
            "/api/setup",
            json!({
                "location": server.default_location.display().to_string(),
                "password": PASSWORD,
            }),
        )
        .await?;
    let saved = ConfigStore::new(server.scratch.0.join("config.json"))
        .load()?
        .ok_or("no config")?;
    assert_eq!(saved.preferences.theme, Theme::Rose);
    assert!(saved.vault_path.is_some());
    Ok(())
}

#[tokio::test]
async fn export_to_a_folder_never_picked_is_rejected_and_writes_nothing() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let node = server.store("notes.txt", b"secret").await?;
    let folder = server.export_folder()?;
    let reply = server.export(&node, &folder).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(fs::read_dir(&folder)?.count(), 0);
    Ok(())
}

#[tokio::test]
async fn export_to_a_folder_picked_only_for_import_or_as_a_location_is_rejected() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let node = server.store("notes.txt", b"secret").await?;
    let folder = server.export_folder()?;
    server.grants.allow(GrantKind::Import, [folder.clone()])?;
    server.grants.allow(GrantKind::Location, [folder.clone()])?;
    let reply = server.export(&node, &folder).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(fs::read_dir(&folder)?.count(), 0);
    Ok(())
}

#[tokio::test]
async fn export_to_a_picked_folder_writes_an_unencrypted_copy_and_keeps_the_item() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let node = server.store("notes.txt", b"plain words").await?;
    let folder = server.export_folder()?;
    server.grants.allow(GrantKind::Export, [folder.clone()])?;
    let reply = server.export(&node, &folder).await?;
    server.wait_until_done("/api/export").await?;
    assert_eq!(reply.status, 200);
    assert_eq!(fs::read(folder.join("notes.txt"))?, b"plain words");
    assert_eq!(server.nodes().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn export_into_the_vault_folder_is_refused() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let node = server.store("notes.txt", b"secret").await?;
    let inside = server.scratch.0.join("vault").join("blobs");
    server.grants.allow(GrantKind::Export, [inside.clone()])?;
    let reply = server.export(&node, &inside).await?;
    assert_eq!(reply.status, 400);
    assert!(!inside.join("notes.txt").exists());
    Ok(())
}

#[tokio::test]
async fn lock_during_an_export_is_refused_and_keeps_the_vault_unlocked() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    server.state.0.exporter.mark_running()?;
    let reply = server.send(server.call("POST", "/api/lock")).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.json::<Value>()?["error"],
        "Wait for the export to finish first."
    );
    assert_eq!(server.get("/api/nodes").await?.status, 200);
    Ok(())
}

#[tokio::test]
async fn trash_restore_purge_and_export_without_a_cookie_are_unauthorized() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let statuses = [
        server
            .send(server.anonymous_post("/api/trash"))
            .await?
            .status,
        server
            .send(server.anonymous_post("/api/restore"))
            .await?
            .status,
        server
            .send(server.anonymous_post("/api/purge"))
            .await?
            .status,
        server
            .send(server.anonymous_post("/api/export"))
            .await?
            .status,
    ];
    assert_eq!(statuses, [401, 401, 401, 401]);
    Ok(())
}

#[tokio::test]
async fn trash_keeps_the_item_listed_as_trashed() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let node = server.store("notes.txt", b"later").await?;
    let reply = server.trash(&node).await?;
    let listed = server.nodes().await?;
    assert_eq!(reply.status, 204);
    assert!(listed.iter().all(|item| item.trashed.is_some()));
    assert_eq!(listed.len(), 1);
    Ok(())
}

#[tokio::test]
async fn restore_of_a_trashed_item_puts_it_back() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let node = server.store("notes.txt", b"back").await?;
    server.trash(&node).await?;
    let reply = server
        .post("/api/restore", json!({ "ids": [node.id.as_str()] }))
        .await?;
    assert_eq!(reply.status, 204);
    assert!(
        server
            .nodes()
            .await?
            .iter()
            .all(|item| item.trashed.is_none())
    );
    Ok(())
}

#[tokio::test]
async fn purge_of_a_trashed_item_deletes_it() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let node = server.store("notes.txt", b"gone").await?;
    server.trash(&node).await?;
    let reply = server
        .post("/api/purge", json!({ "ids": [node.id.as_str()] }))
        .await?;
    assert_eq!(reply.status, 204);
    assert_eq!(server.nodes().await?.len(), 0);
    Ok(())
}

#[tokio::test]
async fn purge_of_an_item_not_in_the_trash_is_refused_and_keeps_it() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let node = server.store("notes.txt", b"stay").await?;
    let reply = server
        .post("/api/purge", json!({ "ids": [node.id.as_str()] }))
        .await?;
    assert_eq!(reply.status, 404);
    assert_eq!(server.nodes().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn export_while_locked_is_refused_with_locked_and_writes_nothing() -> TestResult {
    let server = Server::start(VaultState::Locked).await?;
    let folder = server.export_folder()?;
    server.grants.allow(GrantKind::Export, [folder.clone()])?;
    let body = json!({
        "ids": ["0123456789abcdef0123456789abcdef"],
        "destination": folder.display().to_string(),
    });
    let reply = server.post("/api/export", body).await?;
    assert_eq!(reply.status, 423);
    assert_eq!(fs::read_dir(&folder)?.count(), 0);
    Ok(())
}

#[tokio::test]
async fn export_of_a_trashed_item_is_not_found_and_writes_nothing() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let node = server.store("notes.txt", b"trashed").await?;
    server.trash(&node).await?;
    let folder = server.export_folder()?;
    server.grants.allow(GrantKind::Export, [folder.clone()])?;
    let reply = server.export(&node, &folder).await?;
    assert_eq!(reply.status, 404);
    assert_eq!(fs::read_dir(&folder)?.count(), 0);
    Ok(())
}

const NEW_PASSWORD: &str = "a brand new and longer passphrase";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecoveryKeyReply {
    recovery_key: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatusReply {
    has_recovery_key: bool,
}

impl Server {
    async fn unlock_status(&self, password: &str) -> Fallible<u16> {
        let reply = self
            .post("/api/unlock", json!({ "password": password }))
            .await?;
        Ok(reply.status)
    }

    async fn lock(&self) -> Fallible<()> {
        let reply = self.post("/api/lock", json!({})).await?;
        if reply.status != 204 {
            return Err(format!("lock answered {}", reply.status).into());
        }
        Ok(())
    }

    async fn recover(&self, recovery_key: &str) -> Fallible<Reply> {
        let body = json!({ "recoveryKey": recovery_key, "password": NEW_PASSWORD });
        self.post("/api/recover", body).await
    }

    /// `vault.json.bak`, as the replies name it.
    fn header_copy(&self) -> PathBuf {
        self.scratch.0.join("vault").join("vault.json.bak")
    }
}

#[tokio::test]
async fn change_password_lets_only_the_new_password_unlock() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let body = json!({ "current": PASSWORD, "password": NEW_PASSWORD });
    let reply = server.post("/api/password", body).await?;
    server.lock().await?;
    let unlocks = [
        server.unlock_status(PASSWORD).await?,
        server.unlock_status(NEW_PASSWORD).await?,
    ];
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.json::<Value>()?.get("staleBackup"),
        Some(&Value::Null)
    );
    assert_eq!(unlocks, [401, 204]);
    Ok(())
}

#[tokio::test]
async fn change_password_with_a_wrong_current_password_is_unauthorized() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let body = json!({ "current": "not the right password at all", "password": NEW_PASSWORD });
    let reply = server.post("/api/password", body).await?;
    assert_eq!(reply.status, 401);
    Ok(())
}

#[tokio::test]
async fn change_password_while_locked_is_refused_with_locked() -> TestResult {
    let server = Server::start(VaultState::Locked).await?;
    let body = json!({ "current": PASSWORD, "password": NEW_PASSWORD });
    let reply = server.post("/api/password", body).await?;
    assert_eq!(reply.status, 423);
    Ok(())
}

#[tokio::test]
async fn password_and_recovery_routes_without_a_cookie_are_unauthorized() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let statuses = [
        server
            .send(server.anonymous_post("/api/password"))
            .await?
            .status,
        server
            .send(server.anonymous_post("/api/recovery-key"))
            .await?
            .status,
        server
            .send(server.anonymous_post("/api/recover"))
            .await?
            .status,
    ];
    assert_eq!(statuses, [401, 401, 401]);
    Ok(())
}

#[tokio::test]
async fn setup_answers_a_recovery_key_that_is_never_cached() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let location = server.default_location.display().to_string();
    let reply = server
        .post(
            "/api/setup",
            json!({ "location": location, "password": PASSWORD }),
        )
        .await?;
    let key: RecoveryKeyReply = reply.json()?;
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    assert_eq!(key.recovery_key.split('-').count(), 13);
    Ok(())
}

#[tokio::test]
async fn new_recovery_key_is_never_cached_and_resets_the_password() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let reply = server
        .post("/api/recovery-key", json!({ "password": PASSWORD }))
        .await?;
    let key: RecoveryKeyReply = reply.json()?;
    let status: StatusReply = server.get("/api/status").await?.json()?;
    server.lock().await?;
    let recovered = server.recover(&key.recovery_key).await?;
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    assert_eq!(
        reply.json::<Value>()?.get("staleBackup"),
        Some(&Value::Null)
    );
    assert!(status.has_recovery_key);
    assert_eq!(recovered.status, 204);
    assert_eq!(server.unlock_status(NEW_PASSWORD).await?, 204);
    Ok(())
}

#[tokio::test]
async fn new_recovery_key_while_locked_is_refused_with_locked() -> TestResult {
    let server = Server::start(VaultState::Locked).await?;
    let reply = server
        .post("/api/recovery-key", json!({ "password": PASSWORD }))
        .await?;
    assert_eq!(reply.status, 423);
    Ok(())
}

#[tokio::test]
async fn new_recovery_key_with_a_wrong_password_is_unauthorized() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let reply = server
        .post(
            "/api/recovery-key",
            json!({ "password": "not the right password at all" }),
        )
        .await?;
    assert_eq!(reply.status, 401);
    Ok(())
}

#[tokio::test]
async fn recover_with_another_key_is_unauthorized_and_keeps_the_password() -> TestResult {
    let server = Server::start(VaultState::Locked).await?;
    let other_key = ["0000"; 13].join("-");
    let reply = server.recover(&other_key).await?;
    assert_eq!(reply.status, 401);
    assert_eq!(server.unlock_status(PASSWORD).await?, 204);
    Ok(())
}

#[tokio::test]
async fn recover_with_a_garbled_key_is_a_bad_request() -> TestResult {
    let server = Server::start(VaultState::Locked).await?;
    let reply = server.recover("not-a-key").await?;
    assert_eq!(reply.status, 400);
    Ok(())
}

#[tokio::test]
async fn status_names_a_stale_header_copy_only_while_unlocked() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let copy = server.header_copy();
    fs::write(&copy, b"{\"stale\": true}")?;
    let unlocked: Value = server.get("/api/status").await?.json()?;
    server.lock().await?;
    let locked: Value = server.get("/api/status").await?.json()?;
    assert_eq!(unlocked["staleBackup"], json!(copy.display().to_string()));
    assert_eq!(locked.get("staleBackup"), Some(&Value::Null));
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn change_password_names_a_header_copy_it_could_not_update() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let copy = server.header_copy();
    let _other_program = hold_open(&copy, SHARE_READ)?;
    let body = json!({ "current": PASSWORD, "password": NEW_PASSWORD });
    let reply = server.post("/api/password", body).await?;
    assert_eq!(reply.status, 200);
    let stale = reply.json::<Value>()?["staleBackup"].clone();
    assert_eq!(stale, json!(copy.display().to_string()));
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn new_recovery_key_names_a_header_copy_it_could_not_update() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let copy = server.header_copy();
    let _other_program = hold_open(&copy, SHARE_READ)?;
    let reply = server
        .post("/api/recovery-key", json!({ "password": PASSWORD }))
        .await?;
    assert_eq!(reply.status, 200);
    let stale = reply.json::<Value>()?["staleBackup"].clone();
    assert_eq!(stale, json!(copy.display().to_string()));
    Ok(())
}

#[tokio::test]
async fn recover_while_another_window_has_the_vault_open_is_refused() -> TestResult {
    let server = Server::start(VaultState::Locked).await?;
    let other_window = Vault::new(server.scratch.0.join("vault"), FAST_KDF);
    other_window.unlock(PASSWORD)?;
    let reply = server.recover(&["0000"; 13].join("-")).await?;
    let body: Value = reply.json()?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        body["error"],
        json!("This vault is open in another Fortress window.")
    );
    Ok(())
}

/// Past the default 5-minute delay plus the 1-minute grace.
const ABANDONED: Duration = Duration::from_secs(6 * 60 + 1);

impl Server {
    /// Pretends the window's last request was `ago`, without waiting for it.
    fn last_request_was(&self, ago: Duration) -> Fallible<()> {
        let past = Instant::now()
            .checked_sub(ago)
            .ok_or("the clock cannot go back that far")?;
        self.state.record_request(past);
        Ok(())
    }

    async fn unlocked(&self) -> Fallible<bool> {
        let status: Value = self.get("/api/status").await?.json()?;
        status["unlocked"]
            .as_bool()
            .ok_or_else(|| "no unlocked flag".into())
    }
}

#[tokio::test]
async fn preferences_with_an_unoffered_auto_lock_are_refused() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let bad = json!({ "theme": "rose", "viewMode": "grid", "contentProtection": true, "sort": { "key": "name", "direction": "ascending" }, "autoLockMinutes": 10 });
    let reply = server.put("/api/preferences", bad).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        server.get("/api/preferences").await?.json::<Value>()?["autoLockMinutes"],
        5
    );
    Ok(())
}

#[tokio::test]
async fn silent_window_past_the_delay_and_grace_locks_the_vault() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    server.last_request_was(ABANDONED)?;
    let locked = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(true)));
    assert!(!server.unlocked().await?);
    Ok(())
}

#[tokio::test]
async fn silent_window_within_the_delay_and_grace_keeps_the_vault_open() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    server.last_request_was(Duration::from_secs(5 * 60 + 50))?;
    let locked = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(false)));
    assert!(server.unlocked().await?);
    Ok(())
}

#[tokio::test]
async fn silent_window_follows_the_saved_auto_lock_delay() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let one_minute = json!({ "theme": "rose", "viewMode": "grid", "contentProtection": true, "sort": { "key": "name", "direction": "ascending" }, "autoLockMinutes": 1 });
    server.put("/api/preferences", one_minute).await?;
    server.last_request_was(Duration::from_secs(2 * 60 + 1))?;
    let locked = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(true)));
    Ok(())
}

#[tokio::test]
async fn request_with_the_session_counts_as_the_window_calling() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    server.last_request_was(ABANDONED)?;
    server.get("/api/status").await?;
    let locked = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(false)));
    Ok(())
}

#[tokio::test]
async fn request_without_the_session_does_not_count_as_the_window_calling() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    server.last_request_was(ABANDONED)?;
    server.send(server.anonymous_post("/api/lock")).await?;
    let locked = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(true)));
    Ok(())
}

#[tokio::test]
async fn silent_window_during_an_import_keeps_the_vault_open() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    server.state.0.importer.mark_running()?;
    server.last_request_was(ABANDONED)?;
    let locked = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(false)));
    assert_eq!(server.get("/api/nodes").await?.status, 200);
    Ok(())
}

#[tokio::test]
async fn silent_window_during_a_check_keeps_the_vault_open() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    server.state.0.checker.mark_running()?;
    server.last_request_was(ABANDONED)?;
    let locked = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(false)));
    assert_eq!(server.get("/api/nodes").await?.status, 200);
    Ok(())
}

#[tokio::test]
async fn silent_window_during_a_backup_keeps_the_vault_open() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    server.state.0.backup.mark_running()?;
    server.last_request_was(ABANDONED)?;
    let locked = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(false)));
    assert_eq!(server.get("/api/nodes").await?.status, 200);
    Ok(())
}

#[tokio::test]
async fn silent_window_during_an_export_keeps_the_vault_open() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    server.state.0.exporter.mark_running()?;
    server.last_request_was(ABANDONED)?;
    let locked = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(false)));
    assert_eq!(server.get("/api/nodes").await?.status, 200);
    Ok(())
}

#[tokio::test]
async fn silent_window_with_a_locked_vault_changes_nothing() -> TestResult {
    let server = Server::start(VaultState::Locked).await?;
    server.last_request_was(ABANDONED)?;
    let locked = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(false)));
    Ok(())
}

#[tokio::test]
async fn silent_window_without_a_vault_changes_nothing() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    server.last_request_was(ABANDONED)?;
    let locked = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(false)));
    Ok(())
}

/// The setup's recovery key shows with the vault unlocked; the page's heartbeat keeps it open.
#[tokio::test]
async fn vault_made_by_setup_stays_open_while_the_window_calls() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let location = server.default_location.display().to_string();
    server
        .post(
            "/api/setup",
            json!({ "location": location, "password": PASSWORD }),
        )
        .await?;
    server.last_request_was(ABANDONED)?;
    server.get("/api/status").await?;
    let locked = server.state.lock_if_abandoned(Instant::now());
    assert!(matches!(locked, Ok(false)));
    assert!(server.unlocked().await?);
    Ok(())
}

#[derive(Deserialize)]
struct Failure {
    path: String,
}

#[derive(Deserialize)]
struct Finished {
    failures: Vec<Failure>,
}

impl Server {
    /// The folder a test picks as backup destination, granted as the backup picker does.
    fn backup_drive(&self) -> Fallible<PathBuf> {
        let drive = self.scratch.0.join("Backup drive");
        fs::create_dir_all(&drive)?;
        self.grants.allow(GrantKind::Backup, [drive.clone()])?;
        Ok(drive)
    }

    async fn back_up(&self, destination: &Path) -> Fallible<Reply> {
        let body = json!({ "destination": destination.display().to_string() });
        self.post("/api/backup", body).await
    }

    /// Waits for the job at `path` to end and returns the paths of its failures.
    async fn finished(&self, path: &str) -> Fallible<Vec<String>> {
        self.wait_until_done(path).await?;
        let progress: Finished = self.get(path).await?.json()?;
        Ok(progress
            .failures
            .into_iter()
            .map(|failure| failure.path)
            .collect())
    }
}

#[tokio::test]
async fn status_lists_the_onedrive_folders() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    let status: Value = server.get("/api/status").await?.json()?;
    assert_eq!(status["oneDriveFolders"], json!([ONE_DRIVE]));
    Ok(())
}

#[tokio::test]
async fn check_reports_a_file_whose_blob_is_missing_and_keeps_it_listed() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let node = server.store("notes.txt", b"gone").await?;
    fs::remove_file(
        server
            .scratch
            .0
            .join("vault")
            .join("blobs")
            .join(node.id.as_str()),
    )?;
    let started = server.post("/api/check", json!({})).await?;
    let failures = server.finished("/api/check").await?;
    assert_eq!(started.status, 200);
    assert_eq!(failures, ["notes.txt"]);
    assert_eq!(server.nodes().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn check_or_backup_of_a_locked_vault_is_refused() -> TestResult {
    let server = Server::start(VaultState::Locked).await?;
    let drive = server.backup_drive()?;
    let statuses = [
        server.post("/api/check", json!({})).await?.status,
        server.back_up(&drive).await?.status,
    ];
    assert_eq!(statuses, [423, 423]);
    Ok(())
}

#[tokio::test]
async fn check_and_backup_without_a_cookie_are_unauthorized() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let statuses = [
        server
            .send(server.anonymous_post("/api/check"))
            .await?
            .status,
        server
            .send(server.anonymous_post("/api/backup"))
            .await?
            .status,
    ];
    assert_eq!(statuses, [401, 401]);
    Ok(())
}

#[tokio::test]
async fn backup_to_a_folder_not_picked_for_it_is_refused() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let folder = server.export_folder()?;
    server.grants.allow(GrantKind::Export, [folder.clone()])?;
    let reply = server.back_up(&folder).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.json::<Value>()?["error"],
        "Choose the backup folder with the folder picker."
    );
    Ok(())
}

#[tokio::test]
async fn backup_to_a_picked_folder_writes_a_vault_that_opens_with_the_password() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    server.store("notes.txt", b"backed up").await?;
    let drive = server.backup_drive()?;
    let reply = server.back_up(&drive).await?;
    let failures = server.finished("/api/backup").await?;
    let copy = Vault::new(vault_root(&drive), FAST_KDF);
    copy.unlock(PASSWORD)?;
    assert_eq!(reply.status, 200);
    assert_eq!(failures, Vec::<String>::new());
    assert_eq!(copy.nodes()?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn backup_inside_the_vault_is_refused_and_the_grant_is_used_up() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    let inside = server.scratch.0.join("vault").join("blobs");
    server.grants.allow(GrantKind::Backup, [inside.clone()])?;
    let reply = server.back_up(&inside).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.json::<Value>()?["error"],
        "Choose a folder outside the Fortress vault."
    );
    assert!(!server.grants.contains(GrantKind::Backup, &inside)?);
    Ok(())
}

#[tokio::test]
async fn lock_during_a_check_is_refused() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    server.state.0.checker.mark_running()?;
    let reply = server.send(server.call("POST", "/api/lock")).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.json::<Value>()?["error"],
        "Wait for the check to finish first."
    );
    Ok(())
}

#[tokio::test]
async fn setup_during_a_backup_is_refused() -> TestResult {
    let server = Server::start(VaultState::Missing).await?;
    server.state.0.backup.mark_running()?;
    let body = json!({
        "location": server.default_location.display().to_string(),
        "password": PASSWORD,
    });
    let reply = server.post("/api/setup", body).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.json::<Value>()?["error"],
        "Wait for the backup to finish first."
    );
    Ok(())
}

#[tokio::test]
async fn backup_while_one_runs_is_refused() -> TestResult {
    let server = Server::start(VaultState::Unlocked).await?;
    server.state.0.backup.mark_running()?;
    let drive = server.backup_drive()?;
    let reply = server.back_up(&drive).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.json::<Value>()?["error"],
        "Wait for the backup to finish first."
    );
    Ok(())
}
