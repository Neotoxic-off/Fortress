//! Paths as people write them.

use std::path::Path;

/// `\\?\C:\a` as `C:\a` and `\\?\UNC\server\share` as `\\server\share`: a canonical path the way
/// people write it. `None` when it is not valid Unicode.
#[must_use]
pub fn plain_path(canonical: &Path) -> Option<String> {
    let text: &str = canonical.to_str()?;
    Some(match text.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => text.strip_prefix(r"\\?\").unwrap_or(text).to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_path_drops_the_canonical_prefix() {
        let plain: [Option<String>; 3] = [r"\\?\C:\a b", r"\\?\UNC\server\share\c", r"D:\d"]
            .map(|path| plain_path(Path::new(path)));
        assert_eq!(
            plain,
            [r"C:\a b", r"\\server\share\c", r"D:\d"].map(|path| Some(path.to_owned()))
        );
    }
}
