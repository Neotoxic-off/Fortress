//! Each version must ship with its changelog section and the README naming it, so the release
//! notes shown in the app and the README never lag behind the executable.

use std::fs;
use std::path::Path;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn read(name: &str) -> Result<String, std::io::Error> {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(name))
}

/// The lines under `## [version] - date`, up to the next version; the release workflow cuts
/// the release notes the same way.
fn section<'a>(changelog: &'a str, version: &str) -> Option<Vec<&'a str>> {
    let heading: String = format!("## [{version}] - ");
    let mut lines = changelog
        .lines()
        .skip_while(|line| !line.starts_with(&heading));
    lines.next()?;
    Some(
        lines
            .take_while(|line| !line.starts_with("## ["))
            .filter(|line| !line.trim().is_empty())
            .collect(),
    )
}

#[test]
fn changelog_has_a_section_with_notes_for_this_version() -> TestResult {
    let changelog: String = read("CHANGELOG.md")?;
    let notes: Vec<&str> =
        section(&changelog, VERSION).ok_or("CHANGELOG.md has no section for this version")?;
    assert!(
        !notes.is_empty(),
        "the {VERSION} section of CHANGELOG.md is empty"
    );
    Ok(())
}

#[test]
fn changelog_lists_this_version_first() -> TestResult {
    let changelog: String = read("CHANGELOG.md")?;
    let first: &str = changelog
        .lines()
        .find(|line| line.starts_with("## ["))
        .ok_or("CHANGELOG.md has no version")?;
    assert!(
        first.starts_with(&format!("## [{VERSION}] - ")),
        "first version is {first}"
    );
    Ok(())
}

#[test]
fn readme_badge_names_this_version() -> TestResult {
    let readme: String = read("README.md")?;
    assert!(
        readme.contains(&format!("badge/LTS-v{VERSION}-")),
        "the README LTS badge does not say v{VERSION}"
    );
    assert!(readme.contains(&format!("releases/tag/v{VERSION}\"")));
    Ok(())
}

#[test]
fn section_stops_at_the_next_version_and_misses_an_unknown_one() {
    let changelog: &str =
        "# Changelog\n\n## [1.0.0] - 2027-01-01\n\n- New\n\n## [0.9.0] - 2026-01-01\n\n- Old\n";
    assert_eq!(section(changelog, "1.0.0"), Some(vec!["- New"]));
    assert_eq!(section(changelog, "0.9.0"), Some(vec!["- Old"]));
    assert_eq!(section(changelog, "0.9"), None);
}
