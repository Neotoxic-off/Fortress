//! The `OneDrive` folders of this PC. Sync conflicts can damage a vault kept in one, and `OneDrive`
//! keeps old versions and a recycle bin of what Fortress deletes there; the page warns about both.

use std::ffi::OsString;

/// Personal, work or school: `OneDrive` sets each to the root of its folder.
const VARIABLES: [&str; 3] = ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"];

/// The `OneDrive` folders the environment names, each once; `lookup` reads one variable.
pub fn folders(lookup: impl Fn(&'static str) -> Option<OsString>) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for value in VARIABLES.into_iter().filter_map(lookup) {
        let Some(folder) = value.to_str().map(str::trim) else {
            continue;
        };
        let known: bool = found.iter().any(|seen| seen.eq_ignore_ascii_case(folder));
        if !folder.is_empty() && !known {
            found.push(folder.to_owned());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn environment(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        move |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    #[test]
    fn folders_lists_each_onedrive_folder_once() {
        let lookup = environment(&[
            ("OneDrive", r"C:\Users\me\OneDrive"),
            ("OneDriveConsumer", r"C:\Users\me\onedrive"),
            ("OneDriveCommercial", r"C:\Users\me\OneDrive - Contoso"),
        ]);
        assert_eq!(
            folders(lookup),
            [r"C:\Users\me\OneDrive", r"C:\Users\me\OneDrive - Contoso"]
        );
    }

    #[test]
    fn folders_without_onedrive_or_with_empty_values_is_empty() {
        assert_eq!(
            folders(environment(&[("OneDrive", "  ")])),
            Vec::<String>::new()
        );
        assert_eq!(folders(environment(&[])), Vec::<String>::new());
    }
}
