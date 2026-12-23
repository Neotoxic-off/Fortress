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
