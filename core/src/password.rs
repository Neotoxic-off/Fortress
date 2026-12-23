//! Password rules beyond the minimum length. The page mirrors them as a hint
//! (web/src/password.ts); this module decides.

pub const PATTERN: &str = "Not just one character repeated or a straight run like abcd or 1234.";

/// Why the password is too easy to guess, if it is.
#[must_use]
pub fn weakness(password: &str) -> Option<&'static str> {
    is_straight_run(password).then_some(PATTERN)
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
        weakness_of_a_passphrase_is_none: "correct horse battery staple" => None,
        weakness_of_an_empty_password_is_the_pattern: "" => Some(PATTERN),
    }
}
