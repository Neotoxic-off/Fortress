//! The cookie and host guard, the launch handshake and the page, its scripts and stylesheets.

use super::super::STYLES;
use super::{Call, Reply, Server, TOKEN, VaultState};
use fortress_core::testing::TestResult;

#[tokio::test]
async fn request_without_a_cookie_is_unauthorized() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let reply: Reply = server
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
    let server: Server = Server::start(VaultState::Missing).await?;
    let reply: Reply = server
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
    let server: Server = Server::start(VaultState::Missing).await?;
    let reply: Reply = server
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
    let server: Server = Server::start(VaultState::Missing).await?;
    let reply: Reply = server
        .send(Call {
            host: "evil.example".to_owned(),
            ..server.call("GET", "/api/status")
        })
        .await?;
    assert_eq!(reply.status, 403);
    Ok(())
}

/// DNS rebinding and other names for this server: only the exact `127.0.0.1:<port>` is served.
#[tokio::test]
async fn request_with_any_other_name_for_this_server_is_forbidden_even_with_the_cookie()
-> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let port: u16 = server.addr.port();
    let hosts: [String; 5] = [
        format!("localhost:{port}"),
        format!("127.0.0.1:{port}."),
        format!("[::1]:{port}"),
        "127.0.0.1".to_owned(),
        String::new(),
    ];
    let replies: Vec<Reply> = futures_util::future::try_join_all(hosts.iter().map(|host| {
        server.send(Call {
            host: host.clone(),
            ..server.call("GET", "/api/status")
        })
    }))
    .await?;
    let statuses: Vec<u16> = replies.iter().map(|reply| reply.status).collect();
    assert_eq!(statuses, [403; 5]);
    Ok(())
}

/// A web page in the user's browser posts a form here: no cookie reaches this server.
#[tokio::test]
async fn cross_site_form_post_without_the_cookie_is_unauthorized_and_locks_nothing() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let request: String = format!(
        "POST /api/lock HTTP/1.1\r\nHost: {}\r\nOrigin: https://evil.example\r\n\
         Sec-Fetch-Site: cross-site\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\
         Connection: close\r\n\r\n{{}}",
        server.addr
    );
    let reply: Reply = server.send_raw(request).await?;
    assert_eq!(reply.status, 401);
    assert_eq!(
        server
            .get("/api/status")
            .await?
            .json::<serde_json::Value>()?["unlocked"],
        true
    );
    Ok(())
}

/// A body past the 2 MiB limit is refused, so no request makes the server hold more.
#[tokio::test]
async fn request_with_a_body_past_the_limit_is_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let padding: String = "a".repeat(2 * 1024 * 1024);
    let reply: Reply = server
        .post("/api/trash", serde_json::json!({ "ids": [padding] }))
        .await?;
    assert_eq!(reply.status, 413);
    Ok(())
}

#[tokio::test]
async fn request_with_cookie_and_host_succeeds_and_is_never_cached_or_sniffed() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let reply: Reply = server.get("/api/status").await?;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));
    Ok(())
}

#[tokio::test]
async fn launch_with_a_wrong_token_is_unauthorized_and_sets_no_cookie() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let reply: Reply = server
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
    let server: Server = Server::start(VaultState::Missing).await?;
    let reply: Reply = server
        .send(Call {
            cookie: None,
            ..server.call("GET", &format!("/launch?token={TOKEN}"))
        })
        .await?;
    let cookie: &str = reply.header("set-cookie").unwrap_or_default();
    assert_eq!(reply.status, 303);
    assert_eq!(reply.header("location"), Some("/"));
    assert!(cookie.contains("HttpOnly"), "{cookie}");
    assert!(cookie.contains("SameSite=Strict"), "{cookie}");
    Ok(())
}

#[tokio::test]
async fn index_page_may_frame_its_own_files_but_cannot_be_framed() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let reply: Reply = server.get("/").await?;
    let policy: &str = reply.header("content-security-policy").unwrap_or_default();
    assert!(policy.contains("frame-src 'self'"), "{policy}");
    assert!(policy.contains("frame-ancestors 'none'"), "{policy}");
    Ok(())
}

#[tokio::test]
async fn script_with_an_unknown_name_is_not_found() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    assert_eq!(server.get("/js/missing.js").await?.status, 404);
    Ok(())
}

#[tokio::test]
async fn script_name_climbing_out_of_the_folder_is_not_found() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    assert_eq!(server.get("/js/..%2Findex.html").await?.status, 404);
    assert_eq!(server.get("/js/../index.html").await?.status, 404);
    Ok(())
}

#[tokio::test]
async fn every_stylesheet_is_served_as_css() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    let paths: Vec<String> = STYLES
        .iter()
        .map(|(name, _)| format!("/css/{name}"))
        .collect();
    let replies: Vec<Reply> =
        futures_util::future::try_join_all(paths.iter().map(|path| server.get(path))).await?;
    let answered: Vec<(Option<&str>, &[u8])> = replies
        .iter()
        .map(|reply| (reply.header("content-type"), reply.body.as_slice()))
        .collect();
    let expected: Vec<(Option<&str>, &[u8])> = STYLES
        .iter()
        .map(|(_, body)| (Some("text/css; charset=utf-8"), body.as_bytes()))
        .collect();
    assert_eq!(answered, expected);
    Ok(())
}

#[tokio::test]
async fn stylesheet_with_an_unknown_name_is_not_found() -> TestResult {
    let server: Server = Server::start(VaultState::Missing).await?;
    assert_eq!(server.get("/css/missing.css").await?.status, 404);
    Ok(())
}
