//! Password rules beyond the minimum length, for new passwords only: a vault keeps opening with
//! the password it has. The page mirrors them as a hint (web/src/password.ts); this module decides.
//!
//! A password is too easy to guess when it has fewer than `MIN_DISTINCT` different characters,
//! is one chunk repeated (`abc1abc1abc1`), or keeps fewer than `MIN_UNPREDICTABLE` characters
//! once these are set aside: runs of `MIN_RUN` or more like `abcd`, `4321`, `aaaa` or `qwer`,
//! years from 1900 to 2099, and common words, also with look-alikes like `p@ssw0rd`.

use zeroize::Zeroizing;

pub const PATTERN: &str = "Too easy to guess. Avoid repeats, runs like abcd, 1234 or qwerty, years and common words like password. A few unrelated words work well.";

/// Fewer different characters than this is too little variety (`abababab`).
const MIN_DISTINCT: usize = 6;
/// Fewer characters than this left once the predictable parts are set aside is too few.
const MIN_UNPREDICTABLE: usize = 10;
/// A run (`abcd`, `4321`, `aaaa`, `qwer`) counts from this many characters.
const MIN_RUN: usize = 4;
/// Rows of the QWERTY and AZERTY keyboards, whose neighbors make easy runs.
const KEYBOARD_ROWS: [&str; 7] = [
    "1234567890",
    "qwertyuiop",
    "asdfghjkl",
    "zxcvbnm",
    "azertyuiop",
    "qsdfghjklm",
    "wxcvbn",
];
const COMMON_WORDS: [&str; 20] = [
    "password",
    "motdepasse",
    "qwerty",
    "azerty",
    "letmein",
    "welcome",
    "admin",
    "iloveyou",
    "fortress",
    "monkey",
    "dragon",
    "sunshine",
    "princess",
    "football",
    "baseball",
    "master",
    "secret",
    "login",
    "hello",
    "summer",
];
/// Digits and symbols written for a letter, as in `p@ssw0rd`.
const LOOKALIKES: [(char, char); 9] = [
    ('0', 'o'),
    ('1', 'i'),
    ('!', 'i'),
    ('3', 'e'),
    ('4', 'a'),
    ('@', 'a'),
    ('5', 's'),
    ('$', 's'),
    ('7', 't'),
];

/// Why the password is too easy to guess, if it is.
#[must_use]
pub fn weakness(password: &str) -> Option<&'static str> {
    let characters: Zeroizing<Vec<char>> = Zeroizing::new(
        password
            .chars()
            .map(|character| character.to_ascii_lowercase())
            .collect(),
    );
    let weak: bool = distinct_count(&characters) < MIN_DISTINCT
        || is_repeated_chunk(&characters)
        || unpredictable_count(&characters) < MIN_UNPREDICTABLE;
    weak.then_some(PATTERN)
}

fn distinct_count(characters: &[char]) -> usize {
    let mut distinct: Zeroizing<Vec<char>> = Zeroizing::new(characters.to_vec());
    distinct.sort_unstable();
    distinct.dedup();
    distinct.len()
}

/// True when the characters are one chunk written at least twice, the last copy maybe cut
/// short: its smallest period, from the longest border (Knuth-Morris-Pratt), fits twice.
fn is_repeated_chunk(characters: &[char]) -> bool {
    let count: usize = characters.len();
    if count < 2 {
        return false;
    }
    let mut borders: Zeroizing<Vec<usize>> = Zeroizing::new(vec![0; count]);
    for index in 1..count {
        let mut border: usize = borders[index - 1];
        while border > 0 && characters[index] != characters[border] {
            border = borders[border - 1];
        }
        if characters[index] == characters[border] {
            border += 1;
        }
        borders[index] = border;
    }
    2 * (count - borders[count - 1]) <= count
}

fn unpredictable_count(characters: &[char]) -> usize {
    let mut predictable: Vec<bool> = vec![false; characters.len()];
    let codes: Zeroizing<Vec<Option<u32>>> = Zeroizing::new(
        characters
            .iter()
            .map(|&character| Some(u32::from(character)))
            .collect(),
    );
    mark_runs(&codes, &mut predictable);
    for row in KEYBOARD_ROWS {
        mark_runs(&row_positions(characters, row), &mut predictable);
    }
    mark_years(characters, &mut predictable);
    mark_common_words(characters, &mut predictable);
    predictable.iter().filter(|&&marked| !marked).count()
}

/// Where each character sits on `row`, if it is there.
fn row_positions(characters: &[char], row: &str) -> Zeroizing<Vec<Option<u32>>> {
    Zeroizing::new(
        characters
            .iter()
            .map(|&character| {
                row.chars()
                    .position(|key| key == character)
                    .and_then(|position| u32::try_from(position).ok())
            })
            .collect(),
    )
}

/// Marks every stretch of `MIN_RUN` or more positions going down by one, staying, or going up.
fn mark_runs(positions: &[Option<u32>], predictable: &mut [bool]) {
    for step in [-1_i64, 0, 1] {
        let mut start: usize = 0;
        for index in 1..=positions.len() {
            let continues: bool =
                index < positions.len() && follows(positions[index - 1], positions[index], step);
            if !continues {
                if index - start >= MIN_RUN {
                    predictable[start..index].fill(true);
                }
                start = index;
            }
        }
    }
}

fn follows(previous: Option<u32>, next: Option<u32>, step: i64) -> bool {
    matches!((previous, next), (Some(previous), Some(next)) if i64::from(next) - i64::from(previous) == step)
}

/// Marks 1900 to 2099.
fn mark_years(characters: &[char], predictable: &mut [bool]) {
    for (start, window) in characters.windows(4).enumerate() {
        let century: bool = matches!(window[..2], ['1', '9'] | ['2', '0']);
        if century && window[2..].iter().all(char::is_ascii_digit) {
            predictable[start..start + 4].fill(true);
        }
    }
}

fn mark_common_words(characters: &[char], predictable: &mut [bool]) {
    let letters: Zeroizing<Vec<char>> = Zeroizing::new(
        characters
            .iter()
            .map(|&character| letter_for(character))
            .collect(),
    );
    for word in COMMON_WORDS {
        let word: Vec<char> = word.chars().collect();
        for (start, window) in letters.windows(word.len()).enumerate() {
            if window == word.as_slice() {
                predictable[start..start + word.len()].fill(true);
            }
        }
    }
}

fn letter_for(character: char) -> char {
    LOOKALIKES
        .iter()
        .find(|(lookalike, _)| *lookalike == character)
        .map_or(character, |&(_, letter)| letter)
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! weakness_tests {
        ($($name:ident: $password:expr => $expected:expr,)*) => {$(
            #[test]
            fn $name() {
                assert_eq!(weakness($password), $expected);
            }
        )*};
    }

    weakness_tests! {
        weakness_of_an_empty_password_is_the_pattern: "" => Some(PATTERN),
        weakness_of_one_repeated_character_is_the_pattern: "aaaaaaaaaaaaaaaa" => Some(PATTERN),
        weakness_of_a_repeated_character_in_mixed_case_is_the_pattern: "aAaAaAaAaAaAaAaA" => Some(PATTERN),
        weakness_of_a_rising_run_is_the_pattern: "abcdefghijklmnop" => Some(PATTERN),
        weakness_of_a_falling_run_is_the_pattern: "987654321" => Some(PATTERN),
        weakness_of_a_rising_run_in_capitals_is_the_pattern: "ABCDEFGHIJKLMNOP" => Some(PATTERN),
        weakness_of_a_run_that_turns_is_the_pattern: "abcdefghgfedcba1" => Some(PATTERN),
        weakness_of_five_distinct_characters_is_the_pattern: "abaca-dabaca-dab" => Some(PATTERN),
        weakness_of_a_repeated_chunk_is_the_pattern: "horse!horse!horse!" => Some(PATTERN),
        weakness_of_a_repeated_chunk_cut_short_is_the_pattern: "tulip7tulip7tul" => Some(PATTERN),
        weakness_of_a_common_word_and_a_digit_run_is_the_pattern: "Password1234567" => Some(PATTERN),
        weakness_of_a_common_word_with_lookalikes_is_the_pattern: "P@ssw0rd!Fortress" => Some(PATTERN),
        weakness_of_a_keyboard_row_and_a_year_is_the_pattern: "qwertyuiop2024!!" => Some(PATTERN),
        weakness_of_an_azerty_row_is_the_pattern: "azertyuiopqsdfgh" => Some(PATTERN),
        weakness_of_a_word_a_year_and_repeats_is_the_pattern: "Summer1999!!!!!!" => Some(PATTERN),
        weakness_of_nine_unpredictable_characters_is_the_pattern: "Welcome!tulip9mo" => Some(PATTERN),
        weakness_of_ten_unpredictable_characters_is_none: "Welcome!tulip9moo" => None,
        weakness_of_a_passphrase_is_none: "correct horse battery staple" => None,
        weakness_of_a_passphrase_with_a_short_run_is_none: "first abc tulip moon" => None,
        weakness_of_random_characters_is_none: "k7#Rv2!mQ9zLp4x" => None,
        weakness_of_a_word_among_others_is_none: "my password is a tulip moon" => None,
    }

    #[test]
    fn is_repeated_chunk_needs_two_copies_of_the_chunk() {
        let results: [bool; 4] = [
            "abab".chars().collect::<Vec<char>>(),
            "abcab".chars().collect(),
            "a".chars().collect(),
            "abcabca".chars().collect(),
        ]
        .map(|characters| is_repeated_chunk(&characters));
        assert_eq!(results, [true, false, false, true]);
    }
}
