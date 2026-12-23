//! Serving stored files and refusing malformed ids.

use super::{Call, Reply, Server, VaultState};
use fortress_core::index::Node;
use fortress_core::testing::TestResult;

#[tokio::test]
async fn file_with_a_range_returns_exactly_those_bytes() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let node: Node = server.store("notes.txt", b"hello world").await?;
    let reply: Reply = server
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
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let node: Node = server
        .store("page.html", b"<script>alert(1)</script>")
        .await?;
    let reply: Reply = server
        .get(&format!("/api/files/{}", node.id.as_str()))
        .await?;
    let policy: &str = reply.header("content-security-policy").unwrap_or_default();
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
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let node: Node = server.store("report.pdf", b"%PDF-1.7").await?;
    let reply: Reply = server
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
async fn malformed_node_ids_are_refused_without_a_server_error() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let uppercase: Reply = server
        .get("/api/files/0123456789ABCDEF0123456789ABCDEF")
        .await?;
    let climbing: Reply = server.get("/api/thumbs/..%2F..%2Fvault.json").await?;
    assert!(
        matches!(uppercase.status, 400 | 404),
        "{}",
        uppercase.status
    );
    assert!(matches!(climbing.status, 400 | 404), "{}", climbing.status);
    Ok(())
}

#[tokio::test]
async fn file_whose_blob_was_swapped_with_one_of_the_same_size_is_refused() -> TestResult {
    let server: Server = Server::start(VaultState::Unlocked).await?;
    let first: Node = server.store("first.txt", b"alpha").await?;
    let other: Node = server.store("other.txt", b"bravo").await?;
    let blobs: std::path::PathBuf = server.scratch.0.join("vault").join("blobs");
    let held: std::path::PathBuf = blobs.join("held");
    std::fs::rename(blobs.join(first.id.as_str()), &held)?;
    std::fs::rename(blobs.join(other.id.as_str()), blobs.join(first.id.as_str()))?;
    std::fs::rename(&held, blobs.join(other.id.as_str()))?;
    let reply: Reply = server
        .send(Call {
            range: Some("bytes=0-3"),
            ..server.call("GET", &format!("/api/files/{}", first.id.as_str()))
        })
        .await?;
    assert_eq!(reply.status, 400);
    assert!(!reply.body.windows(4).any(|bytes| bytes == b"brav"));
    Ok(())
}
