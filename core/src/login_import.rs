//! Reads the file another password manager exports: Bitwarden's JSON, or the CSV of Chrome, Edge,
//! Firefox, Safari, Bitwarden, 1Password, `KeePassXC`, `LastPass` and others, told by its header.

use serde::Deserialize;
use zeroize::Zeroizing;

use crate::secret::Secret;
use crate::vault::VaultError;
use crate::vault::logins::{LoginChange, LoginField, MOST_LOGINS};

/// The largest file read.
pub const MOST_BYTES: u64 = 32 * 1024 * 1024;
const NOT_KNOWN: &str = "Fortress does not know this file. Export your logins as CSV, or as unencrypted JSON from Bitwarden.";
const CUT_SHORT: &str = "This file is damaged: a quote in it never ends. Export it again.";
const ENCRYPTED: &str =
    "This export is encrypted. Export it again from Bitwarden as unencrypted JSON.";
/// The name of each column in the exports known, in lower case.
const COLUMNS: [(LoginField, &[&str]); 6] = [
    (LoginField::Title, &["title", "name", "account"]),
    (
        LoginField::Username,
        &[
            "username",
            "login_username",
            "user",
            "login",
            "login name",
            "email",
        ],
    ),
    (LoginField::Password, &["password", "login_password"]),
    (
        LoginField::Website,
        &["url", "login_uri", "website", "web site", "urls"],
    ),
    (LoginField::Notes, &["notes", "note", "extra", "comments"]),
    (
        LoginField::Otp,
        &["otpauth", "totp", "login_totp", "otp", "one-time password"],
    ),
];

fn unknown() -> VaultError {
    VaultError::Rejected(NOT_KNOWN.to_owned())
}

fn too_many() -> VaultError {
    VaultError::Rejected(format!("This file holds more than {MOST_LOGINS} logins."))
}

/// What an export holds.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Export {
    pub logins: Vec<LoginChange>,
    /// Entries Fortress has no place for, such as cards.
    pub skipped: usize,
}

impl Export {
    fn add(&mut self, login: Option<LoginChange>) {
        match login {
            Some(login) => self.logins.push(login),
            None => self.skipped += 1,
        }
    }
}

/// The logins `content` holds; an error names what is wrong and never quotes it.
pub fn parse(content: &[u8]) -> Result<Export, VaultError> {
    let text: &str = std::str::from_utf8(content)
        .map_err(|_| unknown())?
        .trim_start_matches('\u{feff}');
    let export: Export = if text.trim_start().starts_with('{') {
        parse_bitwarden(text)?
    } else {
        parse_csv(text)?
    };
    if export.logins.is_empty() {
        return Err(VaultError::Rejected("This file holds no login.".to_owned()));
    }
    if export.logins.len() > MOST_LOGINS {
        return Err(too_many());
    }
    Ok(export)
}

/// The host of an address, to name a login that has no title.
fn host(website: &str) -> &str {
    let rest: &str = website.split_once("://").map_or(website, |(_, rest)| rest);
    let host: &str = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.trim_start_matches("www.")
}

/// Drops empty fields and names the login; `None` when nothing is left of it.
fn finished(mut login: LoginChange) -> Option<LoginChange> {
    login.retain(|_, value| !value.as_str().trim().is_empty());
    if !login.contains_key(&LoginField::Title) {
        let title: Secret = login
            .get(&LoginField::Website)
            .map(|website| host(website.as_str()))
            .filter(|host| !host.is_empty())
            .map(Secret::from)
            .or_else(|| login.get(&LoginField::Username).cloned())?;
        login.insert(LoginField::Title, title);
    }
    (login.len() > 1).then_some(login)
}

#[derive(Deserialize)]
struct Bitwarden {
    #[serde(default)]
    encrypted: bool,
    #[serde(default)]
    items: Vec<BitwardenItem>,
}

#[derive(Deserialize)]
struct BitwardenItem {
    name: Option<Secret>,
    notes: Option<Secret>,
    login: Option<BitwardenLogin>,
    #[serde(rename = "secureNote")]
    secure_note: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    fields: Option<Vec<BitwardenField>>,
}

#[derive(Deserialize)]
struct BitwardenField {
    name: Option<Secret>,
    value: Option<Secret>,
}

#[derive(Default, Deserialize)]
struct BitwardenLogin {
    username: Option<Secret>,
    password: Option<Secret>,
    totp: Option<Secret>,
    uris: Option<Vec<BitwardenUri>>,
}

#[derive(Deserialize)]
struct BitwardenUri {
    uri: Option<Secret>,
}

fn parse_bitwarden(text: &str) -> Result<Export, VaultError> {
    let export: Bitwarden = serde_json::from_str(text).map_err(|_| unknown())?;
    if export.encrypted {
        return Err(VaultError::Rejected(ENCRYPTED.to_owned()));
    }
    let mut read: Export = Export::default();
    for item in export.items {
        read.add(login_of(item));
    }
    Ok(read)
}

/// The notes with what has no field of its own: other addresses, then the user's own fields.
fn all_notes(notes: Option<&Secret>, addresses: &[Secret], fields: &[BitwardenField]) -> Secret {
    let empty: Secret = Secret::default();
    let mut lines: Vec<&str> = notes.map(Secret::as_str).into_iter().collect();
    lines.extend(addresses.iter().map(Secret::as_str));
    let own: Vec<Secret> = fields
        .iter()
        .map(|field| {
            let name: &Secret = field.name.as_ref().unwrap_or(&empty);
            let value: &Secret = field.value.as_ref().unwrap_or(&empty);
            Secret::new(format!("{}: {}", name.as_str(), value.as_str()))
        })
        .collect();
    lines.extend(own.iter().map(Secret::as_str));
    Secret::new(lines.join("\n"))
}

/// A login or a secure note; `None` for a card or an identity.
fn login_of(item: BitwardenItem) -> Option<LoginChange> {
    let login: BitwardenLogin = match (item.login, item.secure_note) {
        (Some(login), _) => login,
        (None, Some(_)) => BitwardenLogin::default(),
        (None, None) => return None,
    };
    let mut addresses = login
        .uris
        .unwrap_or_default()
        .into_iter()
        .filter_map(|uri| uri.uri);
    let website: Option<Secret> = addresses.next();
    let others: Vec<Secret> = addresses.collect();
    let notes: Secret = all_notes(
        item.notes.as_ref(),
        &others,
        &item.fields.unwrap_or_default(),
    );
    let fields: [(LoginField, Option<Secret>); 6] = [
        (LoginField::Title, item.name),
        (LoginField::Username, login.username),
        (LoginField::Password, login.password),
        (LoginField::Website, website),
        (LoginField::Notes, Some(notes)),
        (LoginField::Otp, login.totp),
    ];
    finished(
        fields
            .into_iter()
            .filter_map(|(field, value)| Some((field, value?)))
            .collect(),
    )
}

type Row = Vec<Zeroizing<String>>;

/// The rows of a CSV file (RFC 4180): a quoted cell may hold commas, lines and doubled quotes.
/// Empty ones are left out. A file that ends inside a quote would lose the rows after it.
fn rows(text: &str) -> Result<Vec<Row>, VaultError> {
    let mut rows: Vec<Row> = Vec::new();
    let mut row: Row = Vec::new();
    let mut cell: Zeroizing<String> = Zeroizing::default();
    let mut quoted: bool = false;
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '"' if quoted && characters.peek() == Some(&'"') => {
                characters.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if cell.is_empty() => quoted = true,
            ',' if !quoted => row.push(std::mem::take(&mut cell)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                add_row(&mut rows, std::mem::take(&mut row))?;
            }
            other => cell.push(other),
        }
    }
    if quoted {
        return Err(VaultError::Rejected(CUT_SHORT.to_owned()));
    }
    row.push(cell);
    add_row(&mut rows, row)?;
    Ok(rows)
}

fn add_row(rows: &mut Vec<Row>, row: Row) -> Result<(), VaultError> {
    if row.iter().all(|cell| cell.trim().is_empty()) {
        return Ok(());
    }
    // The header comes on top.
    if rows.len() > MOST_LOGINS {
        return Err(too_many());
    }
    rows.push(row);
    Ok(())
}

/// Which column holds each field.
fn columns(header: &Row) -> Vec<(LoginField, usize)> {
    let names: Vec<String> = header
        .iter()
        .map(|name| name.trim().to_lowercase())
        .collect();
    COLUMNS
        .iter()
        .filter_map(|(field, known)| {
            let column: usize = known
                .iter()
                .find_map(|known| names.iter().position(|name| name == known))?;
            Some((*field, column))
        })
        .collect()
}

fn parse_csv(text: &str) -> Result<Export, VaultError> {
    let rows: Vec<Row> = rows(text)?;
    let (header, logins): (&Row, &[Row]) = rows.split_first().ok_or_else(unknown)?;
    let columns: Vec<(LoginField, usize)> = columns(header);
    if !columns
        .iter()
        .any(|(field, _)| *field == LoginField::Password)
    {
        return Err(unknown());
    }
    let mut read: Export = Export::default();
    for row in logins {
        let fields: LoginChange = columns
            .iter()
            .filter_map(|(field, column)| Some((*field, Secret::from(row.get(*column)?.as_str()))))
            .collect();
        read.add(finished(fields));
    }
    Ok(read)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::testing::TestResult;

    fn shown(login: &LoginChange) -> Vec<(LoginField, &str)> {
        login
            .iter()
            .map(|(field, value)| (*field, value.as_str()))
            .collect()
    }

    #[test]
    fn exports_of_browsers_and_managers_are_read_by_their_header() -> TestResult {
        use LoginField::{Notes, Otp, Password, Title, Username, Website};
        let chrome: &str =
            "name,url,username,password,note\nMail,https://m.io/,me,\"a,\"\"b\",hi\n";
        let firefox: &str = "\"url\",\"username\",\"password\",\"guid\"\r\n\"https://www.shop.io/x\",\"me\",\"pw\",\"{1}\"\r\n";
        let keepass: &str = "\"Group\",\"Title\",\"Username\",\"Password\",\"URL\",\"Notes\",\"TOTP\"\n\"Root\",\"Bank\",\"me\",\"pw\",\"\",\"two\nlines\",\"otpauth://totp/x?secret=AA\"";
        assert_eq!(
            shown(&parse(chrome.as_bytes())?.logins[0]),
            [
                (Title, "Mail"),
                (Username, "me"),
                (Password, "a,\"b"),
                (Website, "https://m.io/"),
                (Notes, "hi")
            ]
        );
        assert_eq!(
            shown(&parse(firefox.as_bytes())?.logins[0]),
            [
                (Title, "shop.io"),
                (Username, "me"),
                (Password, "pw"),
                (Website, "https://www.shop.io/x")
            ]
        );
        assert_eq!(
            shown(&parse(keepass.as_bytes())?.logins[0]),
            [
                (Title, "Bank"),
                (Username, "me"),
                (Password, "pw"),
                (Notes, "two\nlines"),
                (Otp, "otpauth://totp/x?secret=AA")
            ]
        );
        Ok(())
    }

    #[test]
    fn bitwarden_json_keeps_notes_and_own_fields_and_counts_its_cards() -> TestResult {
        let export: &str = r#"{"encrypted":false,"items":[
            {"name":"Mail","notes":null,"fields":[{"name":"PIN","value":"42"}],
             "login":{"username":"me","password":"pw","totp":null,"uris":[{"uri":"https://m.io"},{"uri":"https://n.io"}]}},
            {"name":"Safe","notes":"left, right","secureNote":{"type":0}},
            {"name":"Card","notes":"x","card":{"number":"1"}}]}"#;
        let export: Export = parse(export.as_bytes())?;
        assert_eq!((export.logins.len(), export.skipped), (2, 1));
        assert_eq!(
            export.logins[0][&LoginField::Notes].as_str(),
            "https://n.io\nPIN: 42"
        );
        assert_eq!(export.logins[1][&LoginField::Notes].as_str(), "left, right");
        Ok(())
    }

    #[test]
    fn a_table_cut_inside_a_quote_or_with_too_many_rows_is_refused() {
        let cut: &str = "name,password\nMail,\"pw\nBank,other\n";
        let long: String = format!("name,password\n{}", "a,b\n".repeat(MOST_LOGINS + 1));
        for content in [cut, long.as_str()] {
            assert!(parse(content.as_bytes()).is_err());
        }
    }

    #[test]
    fn what_is_no_export_is_refused_without_quoting_it() {
        for content in [
            &b""[..],
            b"hunter2",
            b"a,b\n1,2\n",
            b"name,password\n",
            b"{\"items\":\"hunter2\"}",
            b"{\"encrypted\":true,\"items\":[]}",
            b"\xff\xfe\x00",
        ] {
            let refused: Result<Export, VaultError> = parse(content);
            assert!(refused.is_err_and(|error| !error.to_string().contains("hunter2")));
        }
    }

    proptest! {
        #[test]
        fn any_file_is_read_or_refused(content in proptest::collection::vec(any::<u8>(), 0..400)) {
            prop_assert!(parse(&content).is_ok_and(|export| !export.logins.is_empty()) || parse(&content).is_err());
        }

        #[test]
        fn any_table_after_a_header_is_read_or_refused(text in "[a-z,\"\n\r ]{0,200}") {
            let content: String = format!("title,username,password\n{text}");
            if let Ok(Export { logins, .. }) = parse(content.as_bytes()) {
                prop_assert!(logins.iter().all(|login| login.contains_key(&LoginField::Title)));
            }
        }
    }
}
