//! The recovery key: 32 random bytes written in Crockford base32 as dash-separated groups of 4.
//! The 52 symbols carry 260 bits; the last 4 must be zero, which catches some typos.

use anyhow::Result;
use zeroize::Zeroizing;

use crate::crypto::random_bytes;
use crate::vault::VaultError;

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const KEY_BYTES: usize = 32;
const KEY_SYMBOLS: usize = 52;
const GROUP_SIZE: usize = 4;
const BITS_PER_SYMBOL: usize = 5;
const NOT_A_KEY: &str = "That is not a valid recovery key. Check it for typos.";

pub type RecoveryBytes = Zeroizing<[u8; KEY_BYTES]>;

pub fn generate() -> Result<RecoveryBytes> {
    Ok(Zeroizing::new(random_bytes()?))
}

fn bit_at(bytes: &[u8; KEY_BYTES], position: usize) -> u8 {
    bytes
        .get(position / 8)
        .map_or(0, |byte| (byte >> (7 - position % 8)) & 1)
}

fn symbol_at(bytes: &[u8; KEY_BYTES], index: usize) -> char {
    let value: u8 = (0..BITS_PER_SYMBOL).fold(0_u8, |value, bit| {
        (value << 1) | bit_at(bytes, index * BITS_PER_SYMBOL + bit)
    });
    char::from(ALPHABET[usize::from(value)])
}

/// The key as Fortress shows it, and the text its key slot is derived from.
#[must_use]
pub fn format(bytes: &[u8; KEY_BYTES]) -> Zeroizing<String> {
    let mut text: Zeroizing<String> = Zeroizing::new(String::with_capacity(
        KEY_SYMBOLS + KEY_SYMBOLS / GROUP_SIZE,
    ));
    for index in 0..KEY_SYMBOLS {
        if index > 0 && index % GROUP_SIZE == 0 {
            text.push('-');
        }
        text.push(symbol_at(bytes, index));
    }
    text
}

fn is_separator(character: char) -> bool {
    character.is_whitespace() || character == '-'
}

/// Reads O as 0 and I or L as 1, as Crockford base32 asks, in any case.
fn symbol_value(character: char) -> Result<u8, VaultError> {
    let canonical: char = match character.to_ascii_uppercase() {
        'O' => '0',
        'I' | 'L' => '1',
        other => other,
    };
    ALPHABET
        .iter()
        .position(|symbol| char::from(*symbol) == canonical)
        .and_then(|position| u8::try_from(position).ok())
        .ok_or_else(|| {
            VaultError::Rejected(format!(
                "A recovery key holds only letters and digits; \u{201c}{character}\u{201d} is not one of them."
            ))
        })
}

/// `None` when the unused bits at the end are not zero.
fn decode(values: &[u8]) -> Option<RecoveryBytes> {
    let mut bytes: Zeroizing<[u8; 32]> = Zeroizing::new([0_u8; KEY_BYTES]);
    for (index, value) in values.iter().enumerate() {
        for bit in 0..BITS_PER_SYMBOL {
            let position: usize = index * BITS_PER_SYMBOL + bit;
            let set: u8 = (value >> (BITS_PER_SYMBOL - 1 - bit)) & 1;
            match bytes.get_mut(position / 8) {
                Some(byte) => *byte |= set << (7 - position % 8),
                None if set == 1 => return None,
                None => {}
            }
        }
    }
    Some(bytes)
}

/// Ignores case, spaces and dashes; a wrong length or a stray character is refused.
pub fn parse(text: &str) -> Result<RecoveryBytes, VaultError> {
    let count: usize = text
        .chars()
        .filter(|character| !is_separator(*character))
        .count();
    if count != KEY_SYMBOLS {
        return Err(VaultError::Rejected(format!(
            "A recovery key has {KEY_SYMBOLS} letters and digits; this one has {count}."
        )));
    }
    let mut values: Zeroizing<Vec<u8>> = Zeroizing::new(Vec::with_capacity(KEY_SYMBOLS));
    for character in text.chars().filter(|character| !is_separator(*character)) {
        values.push(symbol_value(character)?);
    }
    decode(&values).ok_or_else(|| VaultError::Rejected(NOT_A_KEY.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    /// Every symbol once; the last one, `0`, leaves the 4 unused bits at zero.
    const KEY: &str = "0123-4567-89AB-CDEF-GHJK-MNPQ-RSTV-WXYZ-0123-4567-89AB-CDEF-GHJ0";

    #[test]
    fn format_then_parse_of_random_bytes_returns_the_same_bytes() -> TestResult {
        let bytes: Zeroizing<[u8; 32]> = generate()?;
        assert_eq!(*parse(&format(&bytes))?, *bytes);
        Ok(())
    }

    #[test]
    fn parse_then_format_returns_the_same_text() -> TestResult {
        assert_eq!(format(&*parse(KEY)?).as_str(), KEY);
        Ok(())
    }

    #[test]
    fn format_of_zero_bytes_is_13_groups_of_zeros() {
        assert_eq!(
            format(&[0; KEY_BYTES]).as_str(),
            ["0000"; 13].join("-").as_str()
        );
    }

    macro_rules! tolerant_parse_tests {
        ($($name:ident: $text:expr,)*) => {$(
            #[test]
            fn $name() -> TestResult {
                assert_eq!(*parse(&$text)?, *parse(KEY)?);
                Ok(())
            }
        )*};
    }

    tolerant_parse_tests! {
        parse_ignores_lower_case: KEY.to_lowercase(),
        parse_ignores_missing_dashes: KEY.replace('-', ""),
        parse_ignores_spaces_and_line_breaks: KEY.replace('-', " \n "),
        parse_reads_the_letter_o_as_zero: KEY.replace('0', "O"),
        parse_reads_the_letters_i_and_l_as_one: KEY.replacen('1', "I", 1).replace('1', "l"),
    }

    macro_rules! refused_parse_tests {
        ($($name:ident: $text:expr,)*) => {$(
            #[test]
            fn $name() {
                assert!(matches!(parse($text), Err(VaultError::Rejected(_))));
            }
        )*};
    }

    refused_parse_tests! {
        parse_of_an_empty_text_is_refused: "",
        parse_of_a_key_one_symbol_short_is_refused: &KEY[1..],
        parse_of_a_key_one_symbol_long_is_refused: &format!("{KEY}0"),
        parse_with_the_letter_u_is_refused: &KEY.replacen('A', "U", 1),
        parse_with_punctuation_is_refused: &KEY.replacen('A', "!", 1),
        parse_with_nonzero_unused_bits_is_refused: &format!("{}1", &KEY[..KEY.len() - 1]),
    }
}
