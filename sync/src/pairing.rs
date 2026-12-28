//! Letting a new device in. The creator shows a code that says where it is and holds a secret good
//! for one device and ten minutes. The new device connects with it, both know the same number, and
//! nothing of the vault leaves before the user typed on the creator the number the new device shows:
//! someone who got hold of the code would show another one. Each device draws a part of the number, the
//! new one bound to its part before it sees the other's, so someone between the two, who may have
//! altered the code too, cannot pick a key that gives the number they want.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use fortress_core::crypto::{from_hex, from_hex_bytes, random_bytes, to_hex};
use fortress_core::oplog::{Device, DeviceId, Devices, Role, VaultId};
use fortress_core::vault::{JoinFiles, Joined, SharedFiles, Vault, VaultError};
use iroh::endpoint::{Connection, ConnectionError, RecvStream, SendStream, VarInt};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayUrl, SecretKey};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use zeroize::Zeroizing;

use crate::wire::{Answer, Ask, Refused, ask, read_request, write_answer};
use crate::{
    CONNECT_TIMEOUT, FINISHED, NOT_ALLOWED, Relays, Shared, SyncNode, UNREACHABLE, device_of, note,
    on_vault, resolver,
};

/// What a code brings a device into. Each kind has its own protocol and its own codes, so an
/// invitation to a shared folder never passes for one into the user's own vault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The user's vault, on another PC of theirs.
    Vault,
    /// A folder shared with other people.
    Folder,
}

impl Kind {
    #[must_use]
    pub const fn protocol(self) -> &'static [u8] {
        match self {
            Self::Vault => b"fortress/pair/1",
            Self::Folder => b"fortress/share/1",
        }
    }

    const fn code_prefix(self) -> &'static str {
        match self {
            Self::Vault => "fortress1-",
            Self::Folder => "fortressfolder1-",
        }
    }

    /// The kind the code `text` is of, and what follows its prefix.
    fn of_code(text: &str) -> Option<(Self, &str)> {
        [Self::Vault, Self::Folder]
            .into_iter()
            .find_map(|kind| Some((kind, text.strip_prefix(kind.code_prefix())?)))
    }
}

const CODE_LIFE: Duration = Duration::from_mins(10);
/// How long the creator waits for a relay before it gives a code without one, good on the local
/// network only.
const RELAY_WAIT: Duration = Duration::from_secs(10);
/// For a device that connects to show that it has the code, then to ask for the vault.
const GREETING_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 15 });
/// For the new device to say that it wrote its vault, once everything was sent.
const WRITTEN_TIMEOUT: Duration = Duration::from_mins(15);
/// For the whole way from the number to the vault, on the device that joins.
const JOIN_TIMEOUT: Duration = Duration::from_mins(30);
/// Wrong numbers the user may type before the code ends.
const MOST_MISSES: u8 = 3;
/// The longest log a device that joins takes: far more than a vault of a million files.
const MOST_JOIN_BYTES: usize = 256 * 1024 * 1024;
/// Devices without a proven code served at once, so they leave room for those of the vault.
pub const MOST_GUESTS: usize = 4;
/// How a device that joins closes the connection when it did not get its vault.
const GAVE_UP: VarInt = VarInt::from_u32(3);
const SECRET_BYTES: usize = 16;
const NONCE_BYTES: usize = 16;
const MOST_ADDRESSES: usize = 8;
const MOST_CODE_CHARS: usize = 2048;
/// What Windows allows in the name of a PC.
const MOST_NAME_CHARS: usize = 15;
/// Shown for a PC whose name could pass for the code the user must type.
const NAMELESS: &str = "Device";
/// Digits of the number both devices show.
const NUMBER_DIGITS: usize = 6;
const NUMBER_CONTEXT: &str = "fortress pairing number v1";
const COMMITMENT_CONTEXT: &str = "fortress pairing commitment v1";

const NOT_A_CODE: &str = "That is not a Fortress invitation. Copy the whole invitation again.";
const CODE_USED: &str = "That invitation is no longer valid. Make a new one on the other device.";
const DECLINED: &str = "The other device did not let this one in.";
const NOT_THE_CREATOR: &str = "Only the device that created the vault can add others.";
const NOT_AN_OWNER: &str = "Only an owner of the folder can invite people.";
const NO_FILES: &str = "The other device sent nothing this Fortress can open.";
const GUEST_LEFT: &str = "The other device left before it got the vault.";
const NOT_CONFIRMED: &str = "The other device did not confirm in time.";
const CANCELLED: &str = "You cancelled before the other device confirmed.";
const UNSURE: &str = "The connection was lost at the very end. If the other device did not get the vault, remove it from the list and add it again.";
const CODE_REFUSED: &str = "That invitation is no longer valid, or the connection was lost. Make a new one on the other device.";
const HOST_LEFT: &str =
    "The connection to the other device was lost. Make a new invitation on that device.";
const HOST_REFUSED: &str = "The other device could not add this one. Make a new invitation there.";
const NO_ONE_ASKS: &str = "No device is asking to join.";
const WRONG_NUMBER: &str = "That is not the code the other device shows.";
const TOO_MANY_MISSES: &str = "The code was wrong three times, so the device was not added.";

/// The name of a PC as the network gives it, safe to show: letters, digits, `-` and `_` only, so it
/// holds no sentence that tells the user what to do, and never as many digits as the code the user
/// reads from one screen to the other.
#[must_use]
pub fn pc_name(text: &str) -> String {
    let name: String = text
        .chars()
        .filter(|character: &char| character.is_alphanumeric() || "-_".contains(*character))
        .take(MOST_NAME_CHARS)
        .collect();
    let digits: usize = name
        .chars()
        .filter(|character| character.is_numeric())
        .count();
    if digits < NUMBER_DIGITS {
        name
    } else {
        NAMELESS.to_owned()
    }
}

/// The number both devices show, as "123 456".
pub type Number = String;
type Nonce = [u8; NONCE_BYTES];

/// Where adding a device stands, on the creator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pairing {
    /// No code is valid.
    Idle,
    /// A code is valid, and no device used it yet.
    Waiting {
        left: Duration,
    },
    /// A device used the code: the user types the number it shows.
    Asking {
        name: String,
    },
    /// The user let the device in, and it is being given what the vault starts from.
    Sending,
    /// How it ended.
    Added {
        name: String,
    },
    Declined,
    Failed {
        reason: String,
    },
}

struct Guest {
    device: DeviceId,
    name: String,
    /// This device's part of the number, and what the guest bound itself to before it saw it.
    nonce: Nonce,
    commitment: String,
    /// `None` until the guest gave its part.
    number: Option<Number>,
    /// Wrong numbers typed.
    misses: u8,
    /// `None` until the user answered.
    decision: watch::Sender<Option<bool>>,
    /// Once the device has what the vault starts from, or why it does not.
    ended: Option<Result<(), String>>,
}

impl Guest {
    fn state(&self, left: Option<Duration>) -> Pairing {
        let name: String = self.name.clone();
        if self.misses >= MOST_MISSES {
            return Pairing::Failed {
                reason: TOO_MANY_MISSES.to_owned(),
            };
        }
        match (&self.ended, *self.decision.borrow()) {
            (Some(Ok(())), _) => Pairing::Added { name },
            (_, Some(false)) => Pairing::Declined,
            (Some(Err(reason)), _) => Pairing::Failed {
                reason: reason.clone(),
            },
            (None, Some(true)) => Pairing::Sending,
            (None, None) => match (left, &self.number) {
                (Some(_), Some(_)) => Pairing::Asking { name },
                (Some(left), None) => Pairing::Waiting { left },
                (None, _) => Pairing::Idle,
            },
        }
    }
}

/// What tells the local network of a code, until dropped.
pub type Announced = Box<dyn Send>;

/// A code the creator gave.
pub struct Invitation {
    /// Gone as soon as a device used the code, or its time is over.
    announced: Option<Announced>,
    secret: [u8; SECRET_BYTES],
    /// What the guest may do in a shared folder.
    role: Role,
    until: Instant,
    guest: Option<Guest>,
}

/// What a code holds.
struct Code {
    kind: Kind,
    host: EndpointAddr,
    secret: [u8; SECRET_BYTES],
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "camelCase", deny_unknown_fields)]
enum Request {
    /// The device `name` has the code of this secret, and is bound to a part of the number.
    /// Answered with the other part.
    Hello {
        secret: String,
        name: String,
        commitment: String,
    },
    /// The part `Hello` was bound to.
    Reveal { nonce: String },
    /// What the vault starts from, once the user confirmed.
    Files,
}

impl Ask for Request {
    fn answer_limit(&self) -> usize {
        match self {
            Self::Hello { .. } | Self::Reveal { .. } => 1024,
            // A header is far smaller than the room this leaves for it.
            Self::Files => MOST_JOIN_BYTES + 2 * 1024 * 1024,
        }
    }
}

/// Compares every byte, so the time it takes tells nothing about where they differ.
fn same_secret(left: &[u8; SECRET_BYTES], right: &[u8; SECRET_BYTES]) -> bool {
    left.iter()
        .zip(right)
        .fold(0_u8, |differ, (a, b)| differ | (a ^ b))
        == 0
}

/// What binds a device to `nonce` without telling it.
fn commitment_of(nonce: &Nonce) -> String {
    to_hex(&blake3::derive_key(COMMITMENT_CONTEXT, nonce))
}

/// `parts`: the secret of the code, then the nonce of the host and that of the guest.
fn number_of(host: &DeviceId, guest: &DeviceId, parts: [&[u8; 16]; 3]) -> Number {
    let mut hasher: blake3::Hasher = blake3::Hasher::new_derive_key(NUMBER_CONTEXT);
    hasher.update(host.as_str().as_bytes());
    hasher.update(guest.as_str().as_bytes());
    for part in parts {
        hasher.update(part);
    }
    let mut first: [u8; 8] = [0; 8];
    hasher.finalize_xof().fill(&mut first);
    let number: u64 = u64::from_le_bytes(first) % 1_000_000;
    format!("{:03} {:03}", number / 1000, number % 1000)
}

impl Code {
    /// Id, secret, relay as a length byte and its address, then each IP address as its length, its
    /// bytes and its port: in hex, after `CODE_PREFIX`.
    fn text(&self) -> Result<String> {
        let mut bytes: Vec<u8> = self.host.id.as_bytes().to_vec();
        bytes.extend(self.secret);
        let relay: String = self
            .host
            .relay_urls()
            .next()
            .map_or_default(ToString::to_string);
        bytes.push(u8::try_from(relay.len()).context("the relay address is too long")?);
        bytes.extend(relay.as_bytes());
        for address in self.host.ip_addrs().take(MOST_ADDRESSES) {
            match address.ip() {
                IpAddr::V4(ip) => {
                    bytes.push(4);
                    bytes.extend(ip.octets());
                }
                IpAddr::V6(ip) => {
                    bytes.push(16);
                    bytes.extend(ip.octets());
                }
            }
            bytes.extend(address.port().to_be_bytes());
        }
        Ok(format!("{}{}", self.kind.code_prefix(), to_hex(&bytes)))
    }

    /// Spaces and line breaks, which a copy may add, are ignored.
    fn parse(text: &str) -> Option<Self> {
        if text.len() > MOST_CODE_CHARS {
            return None;
        }
        let compact: String = text.split_whitespace().collect();
        let (kind, digits): (Kind, &str) = Kind::of_code(&compact)?;
        let bytes: Vec<u8> = from_hex_bytes(digits)?;
        let (id, rest): (&[u8; 32], &[u8]) = bytes.split_first_chunk()?;
        let (secret, rest): (&[u8; SECRET_BYTES], &[u8]) = rest.split_first_chunk()?;
        let (length, rest): (&u8, &[u8]) = rest.split_first()?;
        let (relay, mut rest): (&[u8], &[u8]) = rest.split_at_checked(usize::from(*length))?;
        let mut host: EndpointAddr = EndpointAddr::new(EndpointId::from_bytes(id).ok()?);
        if !relay.is_empty() {
            let relay: RelayUrl = std::str::from_utf8(relay).ok()?.parse().ok()?;
            if relay.scheme() != "https" {
                return None;
            }
            host = host.with_relay_url(relay);
        }
        for _ in 0..MOST_ADDRESSES {
            let Some((length, after)): Option<(&u8, &[u8])> = rest.split_first() else {
                break;
            };
            let (ip, after): (&[u8], &[u8]) = after.split_at_checked(usize::from(*length))?;
            let (port, after): (&[u8; 2], &[u8]) = after.split_first_chunk()?;
            let ip: IpAddr = <[u8; 4]>::try_from(ip)
                .map(IpAddr::from)
                .or_else(|_| <[u8; 16]>::try_from(ip).map(IpAddr::from))
                .ok()?;
            host = host.with_ip_addr(SocketAddr::new(ip, u16::from_be_bytes(*port)));
            rest = after;
        }
        rest.is_empty().then_some(Self {
            kind,
            host,
            secret: *secret,
        })
    }
}

/// What the code `text` leads to; `None` when it does not read as one.
#[must_use]
pub fn kind_of(text: &str) -> Option<Kind> {
    Code::parse(text).map(|code| code.kind)
}

impl Relays {
    /// The relays the device that gave `code` uses, else these when the code names none.
    pub fn for_code(&self, code: &str) -> Result<Self> {
        let code: Code = Code::parse(code).context(NOT_A_CODE)?;
        let Some(relay) = code.host.relay_urls().next() else {
            return Ok(self.clone());
        };
        if Self::Public.urls()?.contains(relay) {
            return Ok(Self::Public);
        }
        Self::own(relay.as_str())
    }
}

impl SyncNode {
    /// A code that lets one device join within `CODE_LIFE`; any code given before stops working.
    /// In a shared folder whoever uses it gets `role`.
    pub async fn invite(&self, role: Role) -> Result<String> {
        // Without a relay in time the code still works on the local network.
        if !self.relays.urls()?.is_empty()
            && tokio::time::timeout(RELAY_WAIT, self.endpoint.online())
                .await
                .is_err()
        {
            fortress_core::journal::error(
                "no relay answered: the pairing code is for the local network",
            );
        }
        on_vault(&self.shared, may_invite).await??;
        let host: EndpointAddr = self.address();
        let secret: [u8; SECRET_BYTES] = random_bytes()?;
        let code: Code = Code {
            kind: self.shared.kind,
            host,
            secret,
        };
        let text: String = code.text()?;
        *self.shared.invitation() = Some(Invitation {
            announced: None,
            secret,
            role,
            until: Instant::now() + CODE_LIFE,
            guest: None,
        });
        Ok(text)
    }

    /// Keeps `announced` for as long as the last code waits for a device.
    pub fn keep_announced(&self, announced: Announced) {
        let mut slot = self.shared.invitation();
        let Some(invitation) = slot
            .as_mut()
            .filter(|invitation| invitation.guest.is_none())
        else {
            return;
        };
        let Some(left) = left_of(invitation) else {
            return;
        };
        invitation.announced = Some(announced);
        let secret: [u8; SECRET_BYTES] = invitation.secret;
        let shared: Arc<Shared> = Arc::clone(&self.shared);
        self.shared.spawn(async move {
            tokio::time::sleep(left).await;
            if let Some(ended) = shared
                .invitation()
                .as_mut()
                .filter(|invitation| invitation.secret == secret)
            {
                ended.announced = None;
            }
        });
    }

    #[must_use]
    pub fn pairing(&self) -> Pairing {
        self.shared
            .invitation()
            .as_ref()
            .map_or(Pairing::Idle, |invitation| {
                match (&invitation.guest, left_of(invitation)) {
                    (Some(guest), left) => guest.state(left),
                    (None, Some(left)) => Pairing::Waiting { left },
                    (None, None) => Pairing::Idle,
                }
            })
    }

    /// Lets the device that asks in when `typed` is the number it shows. After `MOST_MISSES` wrong
    /// ones it is turned away.
    pub fn enter_number(&self, typed: &str) -> Result<()> {
        let mut invitation = self.shared.invitation();
        let guest: &mut Guest = asking(&mut invitation)?;
        if guest.number.as_deref().map(digits) == Some(digits(typed)) {
            guest.decision.send_replace(Some(true));
            return Ok(());
        }
        guest.misses += 1;
        if guest.misses >= MOST_MISSES {
            guest.decision.send_replace(Some(false));
            bail!(TOO_MANY_MISSES);
        }
        bail!(WRONG_NUMBER)
    }

    /// Turns away the device that asks.
    pub fn decline_pairing(&self) -> Result<()> {
        asking(&mut self.shared.invitation())?
            .decision
            .send_replace(Some(false));
        Ok(())
    }

    /// True while a code may still bring a device, or tells why it did not: at most `CODE_LIFE`.
    #[must_use]
    pub fn holds_code(&self) -> bool {
        self.shared.invitation().as_ref().is_some_and(|invitation| {
            let added: bool = invitation
                .guest
                .as_ref()
                .is_some_and(|guest| matches!(guest.ended, Some(Ok(()))));
            !added && left_of(invitation).is_some()
        })
    }

    /// True while a device can still use the code, or is being let in: at most `CODE_LIFE`.
    #[must_use]
    pub fn is_adding(&self) -> bool {
        let in_time: bool = self
            .shared
            .invitation()
            .as_ref()
            .is_some_and(|invitation| left_of(invitation).is_some());
        in_time
            && matches!(
                self.pairing(),
                Pairing::Waiting { .. } | Pairing::Asking { .. } | Pairing::Sending
            )
    }

    /// Ends the life of the code now, as if it was given long ago.
    #[cfg(test)]
    pub fn expire_code(&self) {
        if let Some(invitation) = self.shared.invitation().as_mut() {
            invitation.until = Instant::now();
        }
    }

    /// Takes the code back, and turns away a device that waits for an answer.
    pub fn cancel_pairing(&self) {
        self.shared.invitation().take();
    }
}

/// Refuses unless this device may let others in.
fn may_invite(vault: &Vault) -> Result<(), VaultError> {
    let (allowed, refusal): (bool, &str) = if vault.is_shared()? {
        let role: Option<Role> = vault.shared_folder()?.role;
        (role == Some(Role::Owner), NOT_AN_OWNER)
    } else {
        (vault.is_creator()?, NOT_THE_CREATOR)
    };
    if allowed {
        Ok(())
    } else {
        Err(VaultError::Rejected(refusal.to_owned()))
    }
}

/// The device whose number the user is asked for.
fn asking(invitation: &mut Option<Invitation>) -> Result<&mut Guest> {
    invitation
        .as_mut()
        .filter(|invitation| left_of(invitation).is_some())
        .and_then(|invitation| invitation.guest.as_mut())
        .filter(|guest| {
            guest.number.is_some() && guest.ended.is_none() && guest.decision.borrow().is_none()
        })
        .context(NO_ONE_ASKS)
}

fn digits(number: &str) -> String {
    number.chars().filter(char::is_ascii_digit).collect()
}

/// How long `invitation` is still valid; `None` once it is not.
fn left_of(invitation: &Invitation) -> Option<Duration> {
    invitation
        .until
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
}

impl Shared {
    fn invitation(&self) -> std::sync::MutexGuard<'_, Option<Invitation>> {
        self.invitation
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// True while the code waits for a device to use it.
    fn takes_guests(&self) -> bool {
        self.invitation()
            .as_ref()
            .is_some_and(|invitation| left_of(invitation).is_some() && invitation.guest.is_none())
    }

    /// Binds the code to `device` when it knows the secret; the first one to use it keeps it.
    /// Answers with this device's part of the number.
    fn greet(&self, device: &DeviceId, hello: Hello) -> Result<Answer> {
        let refused: Refused = Refused::new(CODE_USED);
        let nonce: Nonce = random_bytes()?;
        let mut slot = self.invitation();
        let Some(invitation) = slot
            .as_mut()
            .filter(|invitation| left_of(invitation).is_some())
        else {
            return Ok(Err(refused));
        };
        let known: bool = from_hex::<SECRET_BYTES>(&hello.secret)
            .is_some_and(|secret| same_secret(&secret, &invitation.secret));
        if !known || invitation.guest.is_some() {
            return Ok(Err(refused));
        }
        invitation.announced = None;
        invitation.guest = Some(Guest {
            device: device.clone(),
            name: pc_name(&hello.name),
            nonce,
            commitment: hello.commitment,
            number: None,
            misses: 0,
            decision: watch::Sender::new(None),
            ended: None,
        });
        Ok(Ok(nonce.to_vec()))
    }

    /// Takes the part of the number `device` was bound to: from here the user is asked.
    fn number_with(&self, host: &DeviceId, device: &DeviceId, nonce: &str) -> Answer {
        let refused: Refused = Refused::new(CODE_USED);
        let mut slot = self.invitation();
        let Some(invitation) = slot.as_mut() else {
            return Err(refused);
        };
        let secret: [u8; SECRET_BYTES] = invitation.secret;
        let guest: Option<&mut Guest> = invitation
            .guest
            .as_mut()
            .filter(|guest| guest.device == *device && guest.number.is_none());
        let (Some(guest), Some(nonce)) = (guest, from_hex::<NONCE_BYTES>(nonce)) else {
            return Err(refused);
        };
        if commitment_of(&nonce) != guest.commitment {
            return Err(refused);
        }
        guest.number = Some(number_of(host, device, [&secret, &guest.nonce, &nonce]));
        Ok(Vec::new())
    }

    /// Records how letting `device` in ended.
    fn end_with(&self, device: &DeviceId, ended: Result<(), String>) {
        let mut slot = self.invitation();
        if let Some(guest) = slot
            .as_mut()
            .and_then(|invitation| invitation.guest.as_mut())
            .filter(|guest| guest.device == *device)
        {
            guest.ended = Some(ended);
        }
    }

    /// The role the code gives `device`, which used it.
    fn role_for(&self, device: &DeviceId) -> Option<Role> {
        let slot = self.invitation();
        let invitation: &Invitation = slot.as_ref()?;
        let used: bool = invitation
            .guest
            .as_ref()
            .is_some_and(|guest| guest.device == *device);
        used.then_some(invitation.role)
    }

    /// Follows the user's answer about `device`; `None` when it did not use the code.
    fn decision_on(&self, device: &DeviceId) -> Option<(watch::Receiver<Option<bool>>, Instant)> {
        let slot = self.invitation();
        let invitation: &Invitation = slot.as_ref()?;
        let guest: &Guest = invitation.guest.as_ref()?;
        (guest.device == *device).then(|| (guest.decision.subscribe(), invitation.until))
    }
}

/// What `Request::Hello` holds.
struct Hello {
    secret: String,
    name: String,
    commitment: String,
}

/// Serves a device that wants to join. A stranger learns only that it has no valid code.
pub(crate) async fn receive_guest(
    connection: Connection,
    shared: Arc<Shared>,
    device: DeviceId,
) -> Result<()> {
    let place = shared.guests.try_acquire();
    if place.is_err() || !shared.takes_guests() {
        connection.close(NOT_ALLOWED, b"not allowed");
        return Ok(());
    }
    let host: DeviceId = on_vault(&shared, Vault::device_id).await??;
    let greeting = greeted(&connection, &shared, &host, &device);
    let welcome: Result<bool> = tokio::time::timeout(GREETING_TIMEOUT, greeting)
        .await
        .unwrap_or_else(|_| Err(anyhow!("no greeting in time")));
    let ended: Result<()> = match &welcome {
        Ok(true) => bring_in(&connection, &shared, &device).await,
        // Only the device that used the code is told of.
        Ok(false) | Err(_) => Err(anyhow!(GUEST_LEFT)),
    };
    shared.end_with(&device, ended.map_err(|error| error.to_string()));
    if welcome.is_ok() {
        // The guest closes once it read the answer.
        let _closed: Result<_, _> =
            tokio::time::timeout(GREETING_TIMEOUT, connection.closed()).await;
    }
    connection.close(FINISHED, b"");
    welcome.map(drop)
}

/// Agrees on the number with a device that has the code; false when it does not.
async fn greeted(
    connection: &Connection,
    shared: &Shared,
    host: &DeviceId,
    device: &DeviceId,
) -> Result<bool> {
    // One request after the other: a guest has nothing to ask at once.
    let (mut send, mut receive): (SendStream, RecvStream) = connection.accept_bi().await?;
    let answer: Answer = match read_request(&mut receive).await? {
        Request::Hello {
            secret,
            name,
            commitment,
        } => shared.greet(
            device,
            Hello {
                secret,
                name,
                commitment,
            },
        )?,
        Request::Reveal { .. } | Request::Files => Err(Refused::new(CODE_USED)),
    };
    let known: bool = answer.is_ok();
    write_answer(&mut send, async { Ok(answer) }).await?;
    if !known {
        return Ok(false);
    }
    let (mut send, mut receive): (SendStream, RecvStream) = connection.accept_bi().await?;
    let Request::Reveal { nonce } = read_request(&mut receive).await? else {
        bail!("a greeting without its number");
    };
    let answer: Answer = shared.number_with(host, device, &nonce);
    let agreed: bool = answer.is_ok();
    write_answer(&mut send, async { Ok(answer) }).await?;
    Ok(agreed)
}

/// Lets the device in once the user accepts it, and out again when it did not get its vault: it
/// would stay in the list, and keep the vault on the network, for nothing.
async fn bring_in(connection: &Connection, shared: &Arc<Shared>, device: &DeviceId) -> Result<()> {
    let mut approved: bool = false;
    let given: Result<()> = give_files(connection, shared, device, &mut approved).await;
    let failure: anyhow::Error = if let Err(error) = given {
        error
    } else {
        tokio::select! {
            biased;
            closed = connection.closed() => match closed {
                ConnectionError::ApplicationClosed(close) if close.error_code == FINISHED => {
                    return Ok(());
                }
                ConnectionError::ApplicationClosed(_) => anyhow!(GUEST_LEFT),
                // It may have its vault: a removal is final, so the user decides.
                _ => return Err(anyhow!(UNSURE)),
            },
            () = cancelled(shared, device) => anyhow!(CANCELLED),
            () = tokio::time::sleep(WRITTEN_TIMEOUT) => anyhow!(NOT_CONFIRMED),
        }
    };
    // Before the removal: the device writes its vault only while connected.
    connection.close(NOT_ALLOWED, b"not added");
    if approved {
        let guest: DeviceId = device.clone();
        let kind: Kind = shared.kind;
        let removed: Result<(), VaultError> = on_vault(shared, move |vault| match kind {
            Kind::Vault => vault.remove_device(&guest),
            Kind::Folder => vault.remove_member(&guest),
        })
        .await?;
        if let Err(error) = removed {
            note(
                "a device that did not join stays in the list",
                &error.into(),
            );
        }
    }
    Err(failure)
}

/// Waits until the user takes the code `device` used back.
async fn cancelled(shared: &Shared, device: &DeviceId) {
    if let Some((mut decision, _)) = shared.decision_on(device) {
        // The answer was given already: only the end of the invitation is left to come.
        while decision.changed().await.is_ok() {}
    }
}

/// Fails with what the user is told when the device did not get what the vault starts from.
async fn give_files(
    connection: &Connection,
    shared: &Arc<Shared>,
    device: &DeviceId,
    approved: &mut bool,
) -> Result<()> {
    let mut refused: Option<Refused> = None;
    let answered: Result<()> = async {
        let (mut send, mut receive): (SendStream, RecvStream) =
            tokio::time::timeout(GREETING_TIMEOUT, connection.accept_bi())
                .await
                .context("the vault was not asked for")??;
        let Request::Files = read_request(&mut receive).await? else {
            bail!("a second greeting");
        };
        write_answer(&mut send, async {
            let answer: Answer = tokio::select! {
                accepted = accepted(shared, device) => match accepted {
                    Ok(()) => {
                        *approved = true;
                        files_for(shared, device).await?
                    }
                    Err(refused) => Err(refused),
                },
                _ = connection.closed() => bail!("the device left"),
            };
            refused = answer.as_ref().err().cloned();
            Ok(answer)
        })
        .await
    }
    .await;
    answered.map_err(|error| {
        note("a device could not be let in", &error);
        anyhow!(GUEST_LEFT)
    })?;
    refused.map_or(Ok(()), |reason| Err(reason.into()))
}

/// Waits until the user lets the device in, or tells why it does not come in.
async fn accepted(shared: &Shared, device: &DeviceId) -> Result<(), Refused> {
    let Some((mut decision, until)) = shared.decision_on(device) else {
        return Err(Refused::new(CODE_USED));
    };
    let answered = decision.wait_for(Option::is_some);
    match tokio::time::timeout_at(until.into(), answered).await {
        Ok(Ok(accepted)) if *accepted == Some(true) => Ok(()),
        // An error: the code was taken back or replaced.
        Ok(_) => Err(Refused::new(DECLINED)),
        Err(_) => Err(Refused::new(CODE_USED)),
    }
}

/// Approves the device and gives it what the vault starts from: the length of the header, the
/// header, and the creator's log.
async fn files_for(shared: &Arc<Shared>, device: &DeviceId) -> Result<Answer> {
    if shared.kind == Kind::Folder {
        return folder_for(shared, device).await;
    }
    let guest: DeviceId = device.clone();
    let files: JoinFiles = match on_vault(shared, move |vault| vault.let_in(&guest)).await? {
        Ok(files) => files,
        Err(error) => return Ok(Err(crate::refusal(&error))),
    };
    let length: [u8; 4] = u32::try_from(files.header.len())?.to_be_bytes();
    Ok(Ok([&length[..], &files.header, &files.log].concat()))
}

/// What tells a shared folder from another, as it travels.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FolderNames {
    vault: VaultId,
    genesis: DeviceId,
}

/// Lets the device into the shared folder and gives it what that starts from: its names and its
/// keys, each after its length, then the first owner's log.
async fn folder_for(shared: &Arc<Shared>, device: &DeviceId) -> Result<Answer> {
    let Some(role): Option<Role> = shared.role_for(device) else {
        return Ok(Err(Refused::new(CODE_USED)));
    };
    let guest: DeviceId = device.clone();
    let given: Result<SharedFiles, VaultError> =
        on_vault(shared, move |vault| vault.let_into_folder(&guest, role)).await?;
    let files: SharedFiles = match given {
        Ok(files) => files,
        Err(error) => return Ok(Err(crate::refusal(&error))),
    };
    let names: Vec<u8> = serde_json::to_vec(&FolderNames {
        vault: files.vault,
        genesis: files.genesis,
    })?;
    let mut content: Vec<u8> =
        Vec::with_capacity(8 + names.len() + files.keys.len() + files.log.len());
    for part in [&names, &*files.keys] {
        content.extend(u32::try_from(part.len())?.to_be_bytes());
        content.extend(part);
    }
    content.extend(&files.log);
    Ok(Ok(content))
}

/// The first part of `content`, whose length comes before it, and what follows.
fn split_sized(content: &[u8]) -> Result<(&[u8], &[u8])> {
    let (length, rest): (&[u8; 4], &[u8]) = content.split_first_chunk().context(NO_FILES)?;
    rest.split_at_checked(usize::try_from(u32::from_be_bytes(*length))?)
        .context(NO_FILES)
}

/// What a device starts from.
enum Files {
    Vault(JoinFiles),
    Folder(SharedFiles),
}

impl Files {
    fn read(kind: Kind, content: &[u8]) -> Result<Self> {
        let (first, rest): (&[u8], &[u8]) = split_sized(content)?;
        if kind == Kind::Vault {
            return Ok(Self::Vault(JoinFiles {
                header: first.to_vec(),
                log: rest.to_vec(),
            }));
        }
        let (keys, log): (&[u8], &[u8]) = split_sized(rest)?;
        let names: FolderNames = serde_json::from_slice(first).context(NO_FILES)?;
        Ok(Self::Folder(SharedFiles {
            vault: names.vault,
            genesis: names.genesis,
            keys: Zeroizing::new(keys.to_vec()),
            log: log.to_vec(),
        }))
    }
}

/// A device on its way into a vault, once the creator took its code. Dropping it gives up.
pub struct Joining {
    /// For the user to type on the creator.
    pub number: Number,
    pub kind: Kind,
    host: EndpointAddr,
    device: Device,
    link: Link,
}

/// The way to the creator. Dropping it tells the creator that this device left.
struct Link {
    connection: Connection,
    endpoint: Endpoint,
    /// This device has its vault.
    joined: bool,
}

impl Drop for Link {
    fn drop(&mut self) {
        let end: VarInt = if self.joined { FINISHED } else { GAVE_UP };
        self.connection.close(end, b"");
        // An endpoint dropped before it is closed sends nothing more, the news included.
        let endpoint: Endpoint = self.endpoint.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { endpoint.close().await });
        }
    }
}

impl Joining {
    /// Connects to the device that gave `code`, under a new key, as the device `name`.
    pub async fn start(code: &str, relays: &Relays, name: &str) -> Result<Self> {
        let code: Code = Code::parse(code).context(NOT_A_CODE)?;
        let device: Device = Device::generate()?;
        let endpoint: Endpoint = relays
            .builder()?
            .dns_resolver(resolver())
            .secret_key(SecretKey::from_bytes(device.key.as_bytes()))
            .bind()
            .await?;
        let connecting = endpoint.connect(code.host.clone(), code.kind.protocol());
        let connection: Connection = tokio::time::timeout(CONNECT_TIMEOUT, connecting)
            .await
            .context(UNREACHABLE)?
            .context(UNREACHABLE)?;
        let link: Link = Link {
            connection,
            endpoint,
            joined: false,
        };
        let own: DeviceId = device.id();
        let agreeing = agree(&link.connection, &code, &own, name);
        let number: Number = tokio::time::timeout(CONNECT_TIMEOUT, agreeing)
            .await
            .context(CODE_REFUSED)??;
        Ok(Self {
            number,
            kind: code.kind,
            host: code.host,
            device,
            link,
        })
    }

    /// Waits until the user confirmed on the creator, and receives what the vault starts from.
    pub async fn receive(self) -> Result<Arrived> {
        let asked = ask(&self.link.connection, &Request::Files);
        let content: Vec<u8> = tokio::time::timeout(JOIN_TIMEOUT, asked)
            .await
            .context(HOST_LEFT)?
            .map_err(|error| lost(&error, HOST_LEFT))?
            .map_err(|refused| told_of(&refused))?;
        // It may hold the keys of a shared folder.
        let content: Zeroizing<Vec<u8>> = Zeroizing::new(content);
        Ok(Arrived {
            files: Files::read(self.kind, &content)?,
            host: self.host,
            device: self.device,
            link: self.link,
        })
    }
}

/// What the user is told of a refusal, always in this device's own words: a hostile one could
/// otherwise dictate to the user what to type on the creator.
fn told_of(refused: &Refused) -> anyhow::Error {
    let known: Option<&str> = [DECLINED, CODE_USED]
        .into_iter()
        .find(|reason| Refused::new(reason) == *refused);
    anyhow!(known.unwrap_or(HOST_REFUSED))
}

/// Greets the creator, and returns the number to type there.
async fn agree(
    connection: &Connection,
    code: &Code,
    device: &DeviceId,
    name: &str,
) -> Result<Number> {
    let nonce: Nonce = random_bytes()?;
    let hello: Request = Request::Hello {
        secret: to_hex(&code.secret),
        name: name.to_owned(),
        commitment: commitment_of(&nonce),
    };
    let refused = |error: anyhow::Error| lost(&error, CODE_REFUSED);
    let theirs: Vec<u8> = ask(connection, &hello)
        .await
        .map_err(refused)?
        .map_err(|refused| told_of(&refused))?;
    let theirs: Nonce = theirs.try_into().map_err(|_| anyhow!(CODE_REFUSED))?;
    let reveal: Request = Request::Reveal {
        nonce: to_hex(&nonce),
    };
    ask(connection, &reveal)
        .await
        .map_err(refused)?
        .map_err(|refused| told_of(&refused))?;
    let host: DeviceId = device_of(&code.host.id)?;
    Ok(number_of(&host, device, [&code.secret, &theirs, &nonce]))
}

/// What the user is told of a connection that failed; its cause, which may repeat words of the
/// other device, goes to the journal.
fn lost(error: &anyhow::Error, told: &'static str) -> anyhow::Error {
    note("joining a vault failed", error);
    anyhow!(told)
}

/// What a vault starts from, on the device that joins. The creator takes this device out again
/// when it is dropped before `keep`.
pub struct Arrived {
    files: Files,
    host: EndpointAddr,
    device: Device,
    link: Link,
}

impl Arrived {
    #[cfg(test)]
    pub(crate) async fn closed(&self) {
        self.link.connection.closed().await;
    }

    /// Makes the vault at `root`, which must not exist. It writes files: not for a network thread.
    pub fn write(&self, root: &Path, devices: &Devices) -> Result<Joined> {
        let host: DeviceId = self.present_host()?;
        let Files::Vault(files) = &self.files else {
            bail!(NO_FILES);
        };
        let device: &Device = &self.device;
        Ok(Vault::write_joined(root, files, &host, device, devices)?)
    }

    /// Makes the shared folder at `root`, which must not exist, for `secret` to open. It writes
    /// files: not for a network thread.
    pub fn write_folder(&self, root: &Path, devices: &Devices, secret: &str) -> Result<Joined> {
        let host: DeviceId = self.present_host()?;
        let Files::Folder(files) = &self.files else {
            bail!(NO_FILES);
        };
        let device: &Device = &self.device;
        Ok(Vault::write_shared(
            root, files, &host, device, devices, secret,
        )?)
    }

    /// The shared folder it is, `None` for a vault.
    #[must_use]
    pub const fn folder(&self) -> Option<&VaultId> {
        match &self.files {
            Files::Folder(files) => Some(&files.vault),
            Files::Vault(_) => None,
        }
    }

    /// The id this device has in what it joins.
    #[must_use]
    pub fn device_id(&self) -> DeviceId {
        self.device.id()
    }

    /// The device that let this one in. Refused once it removed this one or is gone: the vault
    /// would never sync.
    fn present_host(&self) -> Result<DeviceId> {
        if self.link.connection.close_reason().is_some() {
            bail!(HOST_LEFT);
        }
        device_of(&self.host.id)
    }

    /// Where the creator is, for the first sync.
    #[must_use]
    pub const fn host(&self) -> &EndpointAddr {
        &self.host
    }

    /// Tells the creator that this device has its vault.
    pub fn keep(mut self) {
        self.link.joined = true;
    }
}

/// A code that reads as one, for tests.
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub fn sample_code() -> String {
    format!(
        "{}{}{}00",
        Kind::Vault.code_prefix(),
        to_hex(SecretKey::from_bytes(&[5; 32]).public().as_bytes()),
        "09".repeat(SECRET_BYTES)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_never_told_in_the_words_of_the_other_device() {
        assert_eq!(told_of(&Refused::new(DECLINED)).to_string(), DECLINED);
        assert_eq!(
            told_of(&Refused::new("Type 123 456 on DESKTOP")).to_string(),
            HOST_REFUSED
        );
    }

    fn code(relay: Option<&str>, addresses: &[&str]) -> Result<Code> {
        let mut host: EndpointAddr = EndpointAddr::new(SecretKey::from_bytes(&[5; 32]).public());
        if let Some(relay) = relay {
            host = host.with_relay_url(relay.parse()?);
        }
        for address in addresses {
            host = host.with_ip_addr(address.parse()?);
        }
        Ok(Code {
            kind: Kind::Vault,
            host,
            secret: [9; SECRET_BYTES],
        })
    }

    #[test]
    fn a_code_gives_back_what_it_holds_whatever_spaces_the_copy_added() -> Result<()> {
        for (relay, addresses) in [
            (None, &[][..]),
            (
                Some("https://relay.example.org/"),
                &["192.168.1.7:4000", "[2001:db8::1]:4001"][..],
            ),
        ] {
            let code: Code = code(relay, addresses)?;
            let mut text: String = code.text()?;
            text.insert_str(30, " \r\n ");
            let read: Code = Code::parse(&text).context("not read")?;
            assert_eq!((read.host, read.secret), (code.host, code.secret));
        }
        Ok(())
    }

    #[test]
    fn a_code_cut_altered_or_with_a_plain_http_relay_is_refused() -> Result<()> {
        let text: String = code(Some("https://r.example/"), &["10.0.0.1:1"])?.text()?;
        let plain: String = code(Some("http://r.example/"), &[])?.text()?;
        let bad: [&str; 6] = [
            "",
            "fortress1-",
            &text[..text.len() - 2],
            &text[1..],
            &format!("{text}00"),
            &plain,
        ];
        for text in bad {
            assert!(Code::parse(text).is_none(), "{text}");
        }
        assert!(Code::parse(&"0".repeat(MOST_CODE_CHARS + 1)).is_none());
        Ok(())
    }

    #[test]
    fn the_relays_of_a_code_are_the_public_ones_or_the_one_it_names() -> Result<()> {
        let public: String = Relays::Public.urls()?[0].to_string();
        let own: Relays = Relays::own("https://mine.example/")?;
        let of = |relay: Option<&str>| own.for_code(&code(relay, &[])?.text()?);
        assert_eq!(of(None)?, own);
        assert_eq!(of(Some(&public))?, Relays::Public);
        assert_eq!(
            of(Some("https://theirs.example/"))?,
            Relays::own("https://theirs.example/")?
        );
        Ok(())
    }

    #[test]
    fn the_number_depends_on_both_devices_the_secret_and_what_each_drew() -> Result<()> {
        let device = |seed: u8| device_of(&SecretKey::from_bytes(&[seed; 32]).public());
        let (host, guest, thief): (DeviceId, DeviceId, DeviceId) =
            (device(1)?, device(2)?, device(3)?);
        let (zero, one): ([u8; 16], [u8; 16]) = ([0; 16], [1; 16]);
        let number: Number = number_of(&host, &guest, [&zero; 3]);
        assert_eq!(number.len(), 7);
        assert_eq!(number, number_of(&host, &guest, [&zero; 3]));
        assert_ne!(number, number_of(&host, &thief, [&zero; 3]));
        for parts in [
            [&one, &zero, &zero],
            [&zero, &one, &zero],
            [&zero, &zero, &one],
        ] {
            assert_ne!(number, number_of(&host, &guest, parts));
        }
        Ok(())
    }
}
