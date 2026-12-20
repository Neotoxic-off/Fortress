//! Password rules beyond the minimum length. The page mirrors the pattern rule as a hint
//! (web/src/password.ts); this module decides.

/// `SecLists` `10k-most-common.txt` (MIT, see assets/common-passwords/LICENSE).
const COMMON_PASSWORDS: &str = include_str!("../assets/common-passwords/10k-most-common.txt");

pub const PATTERN: &str =
    "Use more than one character repeated or a straight run like abcd or 1234.";
pub const COMMON: &str = "That password is on lists of common passwords. Choose another one.";

/// Why the password is too easy to guess, if it is.
pub fn weakness(password: &str) -> Option<&'static str> {
    if is_straight_run(password) {
        Some(PATTERN)
    } else if is_common(password) {
        Some(COMMON)
    } else {
        None
    }
}

/// One character repeated (step 0) or a run going up or down by one (step ±1), any case.
/// Walks the characters twice instead of copying them, so no unwiped copy of the password is made.
fn is_straight_run(password: &str) -> bool {
    let codes = || {
        password
            .chars()
            .map(|character| i64::from(u32::from(character.to_ascii_lowercase())))
    };
    let mut steps = codes()
        .zip(codes().skip(1))
        .map(|(left, right)| right - left);
    match steps.next() {
        Some(first) if (-1..=1).contains(&first) => steps.all(|step| step == first),
        Some(_) => false,
        None => true,
    }
}

fn is_common(password: &str) -> bool {
    COMMON_PASSWORDS
        .lines()
        .any(|common| common.eq_ignore_ascii_case(password))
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
        weakness_of_one_repeated_character_is_the_pattern: "aaaaaaaaaaaaaaaa" => Some(PATTERN),
        weakness_of_a_repeated_character_in_mixed_case_is_the_pattern: "aAaAaAaAaAaAaAaA" => Some(PATTERN),
        weakness_of_a_rising_run_is_the_pattern: "abcdefghijklmnop" => Some(PATTERN),
        weakness_of_a_falling_run_is_the_pattern: "987654321" => Some(PATTERN),
        weakness_of_a_rising_run_in_capitals_is_the_pattern: "ABCDEFGHIJKLMNOP" => Some(PATTERN),
        weakness_of_a_run_that_turns_is_none: "abcdefghgfedcba1" => None,
        weakness_of_a_common_password_is_common: "films+pic+galeries" => Some(COMMON),
        weakness_of_a_common_password_in_capitals_is_common: "FILMS+PIC+GALERIES" => Some(COMMON),
        weakness_of_the_first_common_password_is_common: "password" => Some(COMMON),
        weakness_of_a_common_password_with_more_after_it_is_none: "films+pic+galeries2" => None,
        weakness_of_a_passphrase_is_none: "correct horse battery staple" => None,
        weakness_of_an_empty_password_is_the_pattern: "" => Some(PATTERN),
    }
}
