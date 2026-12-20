//! The HTTP security boundary, exercised through a real listener on 127.0.0.1
//! with raw HTTP/1.1, the way any local process could reach it.

use std::error::Error;
use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{AppState, SESSION_COOKIE, Settings, router};
use crate::config::{ConfigStore, vault_root};
use crate::grants::{GrantKind, Grants};
use crate::index::Node;
use crate::vault::Vault;
use crate::vault::tests::{FAST_KDF, PASSWORD, ScratchDir, TestResult};

type Fallible<T> = Result<T, Box<dyn Error>>;

const TOKEN: &str = "0123456789abcdef0123456789abcdef";
const POLL_INTERVAL: Duration = Duration::from_millis(20);
const MAX_POLLS: u32 = 250;
const SOCKET_TIMEOUT: Duration = Duration::from_secs(10);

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
        let state = AppState::new(Settings {
            token: TOKEN.to_owned(),
            host: addr.to_string(),
            config: ConfigStore::new(scratch.0.join("config.json")),
            default_location: default_location.clone(),
            kdf: FAST_KDF,
            vault_path,
            grants: grants.clone(),
        });
        tokio::spawn(axum::serve(listener, router(state.clone())).into_future());
        let server = Self {
            addr,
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

    async fn wait_for_import(&self) -> Fallible<()> {
        for _ in 0..MAX_POLLS {
            let progress: Progress = self.get("/api/import").await?.json()?;
            if !progress.running {
                return Ok(());
            }
            tokio::task::spawn_blocking(|| std::thread::sleep(POLL_INTERVAL)).await?;
        }
        Err("the import did not finish".into())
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
