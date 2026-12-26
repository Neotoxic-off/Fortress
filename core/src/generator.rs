//! New random passwords, every one as likely as any other of its kind.

use anyhow::Result;
use serde::Deserialize;

use crate::crypto::random_bytes;
use crate::secret::Secret;
use crate::vault::VaultError;

const LOWER: &str = "abcdefghijklmnopqrstuvwxyz";
const UPPER: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const DIGITS: &str = "0123456789";
/// Those every site accepts, where any is.
const SYMBOLS: &str = "!#$%&*+-=?@_";
const SHORTEST: usize = 8;
const LONGEST: usize = 64;

#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Recipe {
    pub length: usize,
    pub digits: bool,
    pub symbols: bool,
}

/// One of `characters`, each as likely: a byte past the last whole share is drawn again.
fn pick(characters: &[u8]) -> Result<char> {
    let share: usize = 256 / characters.len() * characters.len();
    loop {
        let [byte]: [u8; 1] = random_bytes()?;
        if usize::from(byte) < share {
            return Ok(char::from(characters[usize::from(byte) % characters.len()]));
        }
    }
}

/// A password that holds at least one character of every kind asked for.
pub fn generate(recipe: Recipe) -> Result<Secret, VaultError> {
    if !(SHORTEST..=LONGEST).contains(&recipe.length) {
        return Err(VaultError::Rejected(format!(
            "A password has from {SHORTEST} to {LONGEST} characters."
        )));
    }
    let mut kinds: Vec<&str> = vec![LOWER, UPPER];
    kinds.extend(recipe.digits.then_some(DIGITS));
    kinds.extend(recipe.symbols.then_some(SYMBOLS));
    let characters: String = kinds.concat();
    loop {
        // The whole room at once, so growing it leaves no copy behind.
        let mut text: String = String::with_capacity(recipe.length);
        for _ in 0..recipe.length {
            text.push(pick(characters.as_bytes())?);
        }
        let password: Secret = Secret::new(text);
        let whole: bool = kinds
            .iter()
            .all(|kind| password.as_str().chars().any(|found| kind.contains(found)));
        if whole {
            return Ok(password);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestResult;

    #[test]
    fn a_password_has_the_length_and_the_kinds_asked_for() -> TestResult {
        for (length, digits, symbols) in [(8, true, true), (20, true, false), (64, false, false)] {
            let password: Secret = generate(Recipe {
                length,
                digits,
                symbols,
            })?;
            let text: &str = password.as_str();
            assert_eq!(text.len(), length);
            assert_eq!(text.contains(|found| DIGITS.contains(found)), digits);
            assert_eq!(text.contains(|found| SYMBOLS.contains(found)), symbols);
        }
        Ok(())
    }

    #[test]
    fn a_length_out_of_bounds_is_refused() {
        for length in [0, SHORTEST - 1, LONGEST + 1, usize::MAX] {
            let recipe: Recipe = Recipe {
                length,
                digits: true,
                symbols: true,
            };
            assert!(generate(recipe).is_err());
        }
    }

    #[test]
    fn every_character_is_picked_about_as_often() -> TestResult {
        let mut counts: [u32; 26] = [0; 26];
        for _ in 0..26_000 {
            let found: usize = LOWER
                .find(pick(LOWER.as_bytes())?)
                .ok_or("not in the set")?;
            counts[found] += 1;
        }
        assert!(counts.iter().all(|count| (800..1_200).contains(count)));
        Ok(())
    }
}
