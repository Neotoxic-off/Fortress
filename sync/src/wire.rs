//! What two devices say to each other: one request per QUIC stream, as JSON, and its answer: a
//! status byte, after as many `WAIT` bytes as the work takes, then the content. Every read is
//! bounded, and none waits for ever on a device that went quiet.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use fortress_core::crypto::{from_hex, to_hex};
use fortress_core::index::NodeId;
use fortress_core::oplog::{DeviceId, Head};
use fortress_core::vault::LogEnd;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::progress::Transfer;

const REQUEST_LIMIT: usize = 4 * 1024;
/// The bidirectional marks, embeddings, overrides and isolates of Unicode.
const REORDERING: [char; 12] = [
    '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}',
    '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
];
const DONE: u8 = 0;
const REFUSED: u8 = 1;
/// The answer is still being made.
pub const WAIT: u8 = 2;
/// Longest silence of the other device before it counts as gone.
const QUIET_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 45 });
/// How often a device says that it is still at work.
const WAIT_EVERY: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });
/// Bytes read or written at once: small enough that a slow relay carries them within
/// `QUIET_LIMIT`.
const PIECE_BYTES: usize = 64 * 1024;
/// The longest batch taken: it waits in memory until whole, before any signature is checked.
const MOST_LOG_PART_BYTES: usize = 256 * 1024 * 1024;
const REFUSAL_CHARS: usize = 300;
const REFUSAL_BYTES: usize = 4 * REFUSAL_CHARS;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WireEnd {
    device: DeviceId,
    seq: u64,
    hash: String,
}

impl From<&LogEnd> for WireEnd {
    fn from(end: &LogEnd) -> Self {
        Self {
            device: end.device.clone(),
            seq: end.head.seq,
            hash: to_hex(&end.head.hash),
        }
    }
}

impl TryFrom<WireEnd> for LogEnd {
    type Error = anyhow::Error;

    fn try_from(end: WireEnd) -> Result<Self> {
        let hash: [u8; 32] = from_hex(&end.hash).ok_or_else(|| anyhow!("not a frame hash"))?;
        Ok(Self {
            device: end.device,
            head: Head { seq: end.seq, hash },
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "ask",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Request {
    /// Where each log ends there.
    LogEnds,
    /// Every key of a shared folder, which goes only to those who take part in it.
    FolderKeys,
    /// The frames of a log after the end given.
    LogPart { after: WireEnd },
    /// Encrypted bytes of a file.
    BlobPart { id: NodeId, offset: u64 },
    /// Fetch the changes of the device that asks, and answer once done.
    FetchLogs,
    /// Fetch the files of the device that asks, and answer once done.
    FetchFiles,
    /// Tells how far the files the device that asks fetches are. Versions before 1.3.0 fail it.
    Receiving { transfer: Transfer },
}

/// A request and the longest answer read to it.
pub trait Ask: Serialize {
    fn answer_limit(&self) -> usize;
}

impl Ask for Request {
    /// A log part holds at least one batch, however long: a large import is one.
    fn answer_limit(&self) -> usize {
        match self {
            Self::LogEnds
            | Self::FolderKeys
            | Self::FetchLogs
            | Self::FetchFiles
            | Self::Receiving { .. } => 1024 * 1024,
            Self::LogPart { .. } => MOST_LOG_PART_BYTES,
            Self::BlobPart { .. } => 9 * 1024 * 1024,
        }
    }
}

/// The answer to a request: its content, or why the other device refused.
pub type Answer = Result<Vec<u8>, Refused>;

/// Why the other device refused, in its own words: cut short and cleaned, as it may be hostile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused(String);

impl Refused {
    pub fn new(reason: &str) -> Self {
        Self(printable(reason, REFUSAL_CHARS))
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// The first `most` characters of `text` on one line, without control characters nor those that
/// change the order the text is read in.
pub fn printable(text: &str, most: usize) -> String {
    text.chars()
        .take(most)
        .map(|character| {
            if character.is_control() || REORDERING.contains(&character) {
                ' '
            } else {
                character
            }
        })
        .collect()
}

/// Fails when `step`, one read or write, makes no progress for `QUIET_LIMIT`.
async fn in_time<T, E>(step: impl Future<Output = Result<T, E>>) -> Result<T>
where
    anyhow::Error: From<E>,
{
    Ok(tokio::time::timeout(QUIET_LIMIT, step)
        .await
        .context("the other device stopped answering")??)
}

/// The content of an answer as it arrives.
pub struct Reply {
    receive: RecvStream,
    /// Bytes it may still hold.
    left: usize,
}

impl Reply {
    /// Reads what arrived into `buffer` and returns how much, 0 at the end.
    pub async fn read(&mut self, buffer: &mut [u8]) -> Result<usize> {
        let count: usize = in_time(self.receive.read(buffer)).await?.unwrap_or(0);
        self.left = self
            .left
            .checked_sub(count)
            .context("the other device gave too long an answer")?;
        Ok(count)
    }

    async fn status(&mut self) -> Result<u8> {
        loop {
            let mut status: [u8; 1] = [0];
            if self.read(&mut status).await? == 0 {
                bail!("the other device gave an empty answer");
            }
            if status[0] != WAIT {
                return Ok(status[0]);
            }
        }
    }

    /// What is left of the answer. It may hold keys, so no copy stays behind in memory.
    async fn rest(&mut self) -> Result<Vec<u8>> {
        let mut content: Zeroizing<Vec<u8>> = Zeroizing::default();
        let mut buffer: Zeroizing<Vec<u8>> = Zeroizing::new(vec![0; PIECE_BYTES]);
        loop {
            match self.read(&mut buffer).await? {
                0 => return Ok(std::mem::take(&mut *content)),
                count => extend_wiping(&mut content, &buffer[..count]),
            }
        }
    }
}

/// Adds `more` to `content`. Growing in place would leave what it held in the memory given back.
fn extend_wiping(content: &mut Zeroizing<Vec<u8>>, more: &[u8]) {
    let needed: usize = content.len() + more.len();
    if needed > content.capacity() {
        let mut grown: Zeroizing<Vec<u8>> =
            Zeroizing::new(Vec::with_capacity(needed.max(2 * content.capacity())));
        grown.extend_from_slice(content);
        *content = grown;
    }
    content.extend_from_slice(more);
}

/// Sends `request` on a stream of its own; the reply is then read as it arrives. Fails when the
/// connection does, or when the other device stays quiet.
pub async fn ask_for(
    connection: &Connection,
    request: &impl Ask,
) -> Result<Result<Reply, Refused>> {
    let (mut send, receive): (SendStream, RecvStream) = in_time(connection.open_bi()).await?;
    in_time(send.write_all(&serde_json::to_vec(request)?)).await?;
    send.finish()?;
    let mut reply: Reply = Reply {
        receive,
        left: request.answer_limit(),
    };
    match reply.status().await? {
        DONE => Ok(Ok(reply)),
        REFUSED => {
            reply.left = reply.left.min(REFUSAL_BYTES);
            let reason: Vec<u8> = reply.rest().await?;
            Ok(Err(Refused::new(&String::from_utf8_lossy(&reason))))
        }
        _ => bail!("the other device gave an answer this Fortress does not know"),
    }
}

/// Like `ask_for`, for an answer of use only once whole.
pub async fn ask(connection: &Connection, request: &impl Ask) -> Result<Answer> {
    match ask_for(connection, request).await? {
        Ok(mut reply) => Ok(Ok(reply.rest().await?)),
        Err(refused) => Ok(Err(refused)),
    }
}

pub async fn read_request<T: DeserializeOwned>(receive: &mut RecvStream) -> Result<T> {
    let bytes: Vec<u8> = in_time(receive.read_to_end(REQUEST_LIMIT)).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// Sends what `work` gives, telling the other device to wait while it takes long. `work` stops
/// when the other device is gone.
pub async fn write_answer(
    send: &mut SendStream,
    work: impl Future<Output = Result<Answer>>,
) -> Result<()> {
    let mut work = std::pin::pin!(work);
    let answer: Answer = loop {
        match tokio::time::timeout(WAIT_EVERY, &mut work).await {
            Ok(answer) => break answer?,
            Err(_) => in_time(send.write_all(&[WAIT])).await?,
        }
    };
    let (status, content): (u8, Zeroizing<Vec<u8>>) = match answer {
        Ok(content) => (DONE, Zeroizing::new(content)),
        Err(refused) => (REFUSED, Zeroizing::new(refused.0.into_bytes())),
    };
    in_time(send.write_all(&[status])).await?;
    for piece in content.chunks(PIECE_BYTES) {
        in_time(send.write_all(piece)).await?;
    }
    send.finish()?;
    Ok(())
}
