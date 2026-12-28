//! Finding the PC that adds this one on the local network, so the user carries no code from one to
//! the other. Whoever is on the network may read the code, or announce one of their own: what
//! tells the PCs apart is the number the user types from one screen on the other.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::Result;
use fortress_core::crypto::{random_bytes, to_hex};
use fortress_sync::{Kind, kind_of, pc_name};

use crate::server::NearbyPc;

/// What an announcement carries, by name.
pub type Properties = BTreeMap<String, String>;

/// An announcement must have a port. The addresses that count are in the code.
pub const PORT: u16 = 47_811;
const NAME: &str = "name";
/// A property holds 254 bytes at most, so the code goes in parts: `code0`, `code1`...
const CODE: &str = "code";
const PART_CHARS: usize = 200;
const MOST_PARTS: usize = 10;
/// How long a search waits for a first answer.
pub const PATIENCE: Duration = Duration::from_secs(3);

#[cfg(windows)]
pub use windows::WindowsNetwork;

#[cfg(windows)]
mod windows {
    use anyhow::Result;
    use fortress_core::journal;
    use fortress_win::nearby::{self, Announcement};

    use super::{PATIENCE, PORT, new_label, pcs_of, properties_of};
    use crate::server::{Announced, LocalNetwork, NearbyPc};

    const SERVICE: &str = "_fortress._udp.local";

    /// The local network, through Windows.
    pub struct WindowsNetwork;

    impl LocalNetwork for WindowsNetwork {
        fn announce(&self, name: &str, code: &str) -> Result<Announced> {
            let announcement: Announcement =
                nearby::announce(SERVICE, &new_label()?, PORT, &properties_of(name, code))?;
            Ok(Box::new(Ending(Some(announcement))))
        }

        fn find(&self) -> Result<Vec<NearbyPc>> {
            Ok(pcs_of(&nearby::find(SERVICE, PATIENCE)?))
        }
    }

    /// Ends its announcement on a thread of its own: Windows may take seconds to answer.
    struct Ending(Option<Announcement>);

    impl Drop for Ending {
        fn drop(&mut self) {
            let announcement: Option<Announcement> = self.0.take();
            let ending = std::thread::Builder::new().spawn(move || drop(announcement));
            if let Err(error) = ending {
                journal::error(&format!("this device may still be announced: {error}"));
            }
        }
    }
}

/// Two devices may have the same name; their announcements may not.
pub fn new_label() -> Result<String> {
    Ok(format!("fortress-{}", to_hex(&random_bytes::<4>()?)))
}

/// The devices behind `announcements`, each once.
pub fn pcs_of(announcements: &[Properties]) -> Vec<NearbyPc> {
    let mut found: Vec<NearbyPc> = announcements.iter().filter_map(pc_of).collect();
    found.sort_unstable();
    found.dedup();
    found
}

/// `code` is ASCII, so its parts are whole characters.
#[must_use]
pub fn properties_of(name: &str, code: &str) -> Properties {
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
    (!name.is_empty() && kind_of(&code) == Some(Kind::Vault)).then_some(NearbyPc { name, code })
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
    fn a_name_that_could_pass_for_the_code_is_not_shown() {
        let mut announced: Properties = properties_of("STUDIO-PC", &code());
        announced.insert(NAME.to_owned(), "Code482193".to_owned());
        assert_eq!(
            pc_of(&announced).map(|pc| pc.name),
            Some("Device".to_owned())
        );
    }
}
