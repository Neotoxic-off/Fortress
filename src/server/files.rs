//! Serving decrypted files, whole or by range, and their thumbnails.

use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use tokio::sync::{Semaphore, SemaphorePermit};
use tokio::task::JoinError;

use super::folders::Scoped;
use super::nodes::ItemPath;
use super::reauth::reauth_required;
use super::{ApiError, blocking, internal};
use crate::range::{self, RangeRequest};
use fortress_core::crypto::BlobReader;
use fortress_core::index::NodeId;
use fortress_core::vault::{FileInfo, Vault, VaultError};

const MAX_RANGE_BYTES: u64 = 8 * 1024 * 1024;
/// Each thumbnail decode may take up to its source (96 MiB) and the decoder's limit (256 MiB).
const THUMBNAIL_DECODES_AT_ONCE: usize = 2;
static THUMBNAIL_DECODES: Semaphore = Semaphore::const_new(THUMBNAIL_DECODES_AT_ONCE);
const PDF: &str = "application/pdf";
const FILE_POLICY: &str = "sandbox; default-src 'none'";
// Chromium's PDF viewer refuses sandboxed documents, so a PDF may only be framed by the page.
const PDF_POLICY: &str = "frame-ancestors 'self'";

/// Media and PDF keep their type; text is shown as plain text; anything else
/// (HTML, SVG, scripts) is served as opaque bytes so it can never run here. The type is read
/// as browsers do, ignoring case and parameters: a format 2 log or a crafted index may hold any.
fn safe_content_type(stored: &str) -> String {
    let mime: String = stored
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let media: bool = (mime.starts_with("image/") && mime != "image/svg+xml")
        || mime.starts_with("video/")
        || mime.starts_with("audio/")
        || mime == PDF;
    if media {
        mime
    } else if mime.starts_with("text/") {
        "text/plain; charset=utf-8".to_owned()
    } else {
        "application/octet-stream".to_owned()
    }
}

/// RFC 5987 encoding for a download file name.
fn content_disposition(name: &str) -> String {
    let encoded: String = name
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect();
    format!("attachment; filename*=UTF-8''{encoded}")
}

#[derive(Deserialize)]
pub(super) struct FileQuery {
    #[serde(default)]
    download: bool,
}

pub(super) async fn read_file(
    Scoped(state): Scoped,
    Path(ItemPath { id }): Path<ItemPath>,
    Query(query): Query<FileQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    // A download leaves a decrypted copy on disk: only once the user confirmed it is them.
    if query.download && !state.reauthenticated()? {
        return Ok(reauth_required());
    }
    let vault: Arc<Vault> = state.vault()?;
    let (reader, info): (BlobReader<std::fs::File>, FileInfo) =
        blocking(move || vault.open_file(&id)).await?;
    let range: RangeRequest = headers
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
        .map_or(RangeRequest::Full, |value| range::parse(value, info.size));
    let mut response: Response<Body> = match range {
        RangeRequest::Full => full_response(reader, info.size),
        RangeRequest::Partial { start, end } => {
            partial_response(reader, info.size, start, end).await?
        }
        RangeRequest::Unsatisfiable => (
            StatusCode::RANGE_NOT_SATISFIABLE,
            [(header::CONTENT_RANGE, format!("bytes */{}", info.size))],
        )
            .into_response(),
    };
    add_file_headers(response.headers_mut(), &info, query.download)?;
    Ok(response)
}

fn add_file_headers(
    headers: &mut HeaderMap,
    info: &FileInfo,
    download: bool,
) -> Result<(), ApiError> {
    let invalid = |_: header::InvalidHeaderValue| internal("invalid response header");
    let content_type: String = safe_content_type(&info.mime);
    let policy: &str = if content_type == PDF {
        PDF_POLICY
    } else {
        FILE_POLICY
    };
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&content_type).map_err(invalid)?,
    );
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(policy),
    );
    if download {
        headers.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_str(&content_disposition(&info.name)).map_err(invalid)?,
        );
    }
    Ok(())
}

async fn partial_response(
    mut reader: BlobReader<std::fs::File>,
    size: u64,
    start: u64,
    end: u64,
) -> Result<Response, ApiError> {
    // Media elements ask for "bytes=0-"; answering in slices keeps memory bounded.
    let end: u64 = end.min(start + MAX_RANGE_BYTES - 1);
    let bytes: Vec<u8> = blocking(move || Ok(reader.read_range(start, end)?)).await?;
    Ok((
        StatusCode::PARTIAL_CONTENT,
        [(header::CONTENT_RANGE, format!("bytes {start}-{end}/{size}"))],
        bytes,
    )
        .into_response())
}

fn full_response(reader: BlobReader<std::fs::File>, size: u64) -> Response {
    let chunk_count: u64 = reader.chunk_count();
    let chunks =
        futures_util::stream::unfold((Some(reader), 0_u64), move |(reader, index)| async move {
            let reader: BlobReader<std::fs::File> = reader.filter(|_| index < chunk_count)?;
            let read: Result<(BlobReader<std::fs::File>, anyhow::Result<Vec<u8>>), JoinError> =
                tokio::task::spawn_blocking(move || {
                    let mut reader: BlobReader<std::fs::File> = reader;
                    let chunk: anyhow::Result<Vec<u8>> = reader.read_chunk(index);
                    (reader, chunk)
                })
                .await;
            Some(match read {
                Ok((reader, Ok(chunk))) => (Ok(Bytes::from(chunk)), (Some(reader), index + 1)),
                Ok((_, Err(error))) => (Err(std::io::Error::other(error)), (None, index)),
                Err(error) => (Err(std::io::Error::other(error)), (None, index)),
            })
        });
    (
        [(header::CONTENT_LENGTH, size.to_string())],
        Body::from_stream(chunks),
    )
        .into_response()
}

/// Runs `work` on a blocking thread once `gate` has a permit, held until `work` ends even when
/// the request is dropped, so no more decodes than the gate allows run at once.
async fn gated<T: Send + 'static>(
    gate: &'static Semaphore,
    work: impl FnOnce() -> Result<T, VaultError> + Send + 'static,
) -> Result<T, ApiError> {
    let permit: SemaphorePermit<'_> = gate
        .acquire()
        .await
        .map_err(|_| internal("the thumbnail queue is closed"))?;
    blocking(move || {
        let _held: SemaphorePermit<'_> = permit;
        work()
    })
    .await
}

pub(super) async fn read_thumbnail(
    Scoped(state): Scoped,
    Path(ItemPath { id }): Path<ItemPath>,
) -> Result<Response, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    let (cached_vault, cached_id): (Arc<Vault>, NodeId) = (Arc::clone(&vault), id.clone());
    // A thumbnail made earlier only needs decrypting, so only making one waits for the gate.
    let cached: Option<Vec<u8>> =
        blocking(move || cached_vault.cached_thumbnail(&cached_id)).await?;
    let jpeg: Option<Vec<u8>> = match cached {
        Some(jpeg) => Some(jpeg),
        None => gated(&THUMBNAIL_DECODES, move || vault.thumbnail(&id)).await?,
    };
    Ok(match jpeg {
        Some(jpeg) => ([(header::CONTENT_TYPE, "image/jpeg")], jpeg).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    })
}

pub(super) async fn store_thumbnail(
    Scoped(state): Scoped,
    Path(ItemPath { id }): Path<ItemPath>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let vault: Arc<Vault> = state.vault()?;
    gated(&THUMBNAIL_DECODES, move || {
        vault.store_thumbnail(&id, &body)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! content_type_tests {
        ($($name:ident: $mime:expr => $expected:expr,)*) => {$(
            #[test]
            fn $name() {
                assert_eq!(safe_content_type($mime), $expected);
            }
        )*};
    }

    content_type_tests! {
        safe_content_type_keeps_jpeg: "image/jpeg" => "image/jpeg",
        safe_content_type_keeps_video: "video/mp4" => "video/mp4",
        safe_content_type_keeps_audio: "audio/mpeg" => "audio/mpeg",
        safe_content_type_keeps_pdf: "application/pdf" => "application/pdf",
        safe_content_type_turns_html_into_plain_text: "text/html" => "text/plain; charset=utf-8",
        safe_content_type_blocks_svg: "image/svg+xml" => "application/octet-stream",
        safe_content_type_blocks_javascript: "application/javascript" => "application/octet-stream",
        // A format 2 log or a crafted index may hold any type: case and parameters change nothing.
        safe_content_type_blocks_svg_in_other_case: "image/SVG+XML" => "application/octet-stream",
        safe_content_type_blocks_svg_with_parameters: "image/svg+xml; charset=utf-8" => "application/octet-stream",
        safe_content_type_blocks_svg_with_spaces: " image/svg+xml " => "application/octet-stream",
        safe_content_type_drops_parameters_of_media: "image/png; x=1" => "image/png",
        safe_content_type_turns_html_in_other_case_into_plain_text: "TEXT/HTML" => "text/plain; charset=utf-8",
    }

    #[test]
    fn content_disposition_percent_encodes_unicode_and_spaces() {
        assert_eq!(
            content_disposition("Été 2026.jpg"),
            "attachment; filename*=UTF-8''%C3%89t%C3%A9%202026.jpg"
        );
    }

    #[tokio::test]
    async fn gated_work_holds_a_permit_while_it_runs_and_frees_it_after()
    -> Result<(), Box<dyn std::error::Error>> {
        static GATE: Semaphore = Semaphore::const_new(1);
        let Ok(free_while_running) = gated(&GATE, || Ok(GATE.available_permits())).await else {
            return Err("the gated work failed".into());
        };
        assert_eq!((free_while_running, GATE.available_permits()), (0, 1));
        Ok(())
    }
}
