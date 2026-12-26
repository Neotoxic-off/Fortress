//! Finding the PC that adds this one on the local network, so the user carries no code from one to
//! the other. Whoever is on the network may read the code, or announce one of their own: what
//! tells the PCs apart is the number the user types from one screen on the other.

use std::time::Duration;

use anyhow::Result;
use fortress_core::crypto::{random_bytes, to_hex};
use fortress_core::journal;
use fortress_sync::is_code;
use fortress_win::nearby::{self, Announcement, Properties};

use crate::server::{Announced, LocalNetwork, NearbyPc};

const SERVICE: &str = "_fortress._udp.local";
/// An announcement must have a port. The addresses that count are in the code.
const PORT: u16 = 47_811;
const NAME: &str = "name";
/// A property holds 254 bytes at most, so the code goes in parts: `code0`, `code1`...
const CODE: &str = "code";
const PART_CHARS: usize = 200;
const MOST_PARTS: usize = 10;
/// How long a search waits for a first answer.
const PATIENCE: Duration = Duration::from_secs(3);
/// What Windows allows in the name of a PC.
const MOST_NAME_CHARS: usize = 15;

/// The local network, through Windows.
pub struct WindowsNetwork;

impl LocalNetwork for WindowsNetwork {
    fn announce(&self, name: &str, code: &str) -> Result<Announced> {
        // Two PCs may have the same name; their announcements may not.
        let label: String = format!("fortress-{}", to_hex(&random_bytes::<4>()?));
        let announcement: Announcement =
            nearby::announce(SERVICE, &label, PORT, &properties_of(name, code))?;
        Ok(Box::new(Ending(Some(announcement))))
    }

    fn find(&self) -> Result<Vec<NearbyPc>> {
        let mut found: Vec<NearbyPc> = nearby::find(SERVICE, PATIENCE)?
            .iter()
            .filter_map(pc_of)
            .collect();
        found.sort_unstable();
        found.dedup();
        Ok(found)
    }
}

/// Ends its announcement on a thread of its own: Windows may take seconds to answer.
struct Ending(Option<Announcement>);

impl Drop for Ending {
    fn drop(&mut self) {
        let announcement: Option<Announcement> = self.0.take();
        let ending = std::thread::Builder::new().spawn(move || drop(announcement));
        if let Err(error) = ending {
            journal::error(&format!("this PC may still be announced: {error}"));
        }
    }
}

/// Letters, digits, `-` and `_` only: the name comes from the network, and must not hold a
/// sentence that tells the user what to do.
fn pc_name(text: &str) -> String {
    text.chars()
        .filter(|character| character.is_alphanumeric() || "-_".contains(*character))
        .take(MOST_NAME_CHARS)
        .collect()
}

/// `code` is ASCII, so its parts are whole characters.
fn properties_of(name: &str, code: &str) -> Properties {
    let parts = code
        .as_bytes()
        .chunks(PART_CHARS)
        .enumerate()
        .map(|(index, part)| {
            (
                format!("{CODE}{index}"),
                String::from_utf8_lossy(part).into_owned(),
            )
        });
    std::iter::once((NAME.to_owned(), pc_name(name)))
        .chain(parts)
        .collect()
}

fn pc_of(properties: &Properties) -> Option<NearbyPc> {
    let name: String = pc_name(properties.get(NAME)?);
    let code: String = (0..MOST_PARTS)
        .map_while(|index| properties.get(&format!("{CODE}{index}")))
        .map(String::as_str)
        .collect();
    (!name.is_empty() && is_code(&code)).then_some(NearbyPc { name, code })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The id of a device, its secret, and eight addresses with their relay: a long one.
    fn code() -> String {
        fortress_sync::sample_code()
    }

    #[test]
    fn a_pc_is_read_back_from_what_it_announces() {
        let announced: Properties = properties_of("STUDIO-PC", &code());
        assert!(
            announced
                .iter()
                .all(|(key, value)| key.len() + value.len() < 254)
        );
        assert_eq!(
            pc_of(&announced),
            Some(NearbyPc {
                name: "STUDIO-PC".to_owned(),
                code: code()
            })
        );
    }

    #[test]
    fn an_announcement_without_a_name_or_a_sound_code_is_left_out() {
        assert_eq!(pc_of(&Properties::new()), None);
        assert_eq!(pc_of(&properties_of("!!", &code())), None);
        assert_eq!(pc_of(&properties_of("STUDIO-PC", "not a code")), None);
    }

    #[test]
    fn a_name_holds_no_sentence() {
        assert_eq!(pc_name("Type 123 456, now please"), "Type123456nowpl");
        assert_eq!(pc_name("PC-DE-JÉRÔME"), "PC-DE-JÉRÔME");
    }
}
