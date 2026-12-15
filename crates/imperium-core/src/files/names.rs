//! The spelling checks every path of `files.*` passes before anything is opened.
//!
//! A path is a relative name with `/` between folders. These checks run on every OS, so a
//! daemon on Linux refuses what a Windows one would misread (a stream name, a device name, a
//! prefix) and the answer does not depend on where the daemon runs. They only refuse spellings:
//! what a path leads to is decided by the open, through the held directory.

use super::FilesError;

/// Splits `path` into the names to open one after another; empty for the root itself.
pub(super) fn components(path: &str) -> Result<Vec<&str>, FilesError> {
    let refuse = |why: &str| Err(FilesError::BadPath(format!("{path:?} {why}")));
    if path.contains('\0') {
        return refuse("holds a NUL character");
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return refuse("is absolute; give a path relative to the root");
    }
    if path.contains('\\') {
        return refuse("holds a backslash; separate folders with /");
    }
    if path.contains(':') {
        return refuse("holds a colon (a drive or a stream name)");
    }
    let mut names = Vec::new();
    for name in path.split('/') {
        match name {
            "" | "." => {}
            ".." => return refuse("leaves the root with .."),
            _ => {
                if let Some(why) = name_problem(name) {
                    return refuse(why);
                }
                names.push(name);
            }
        }
    }
    Ok(names)
}

/// Why one name (not `.` or `..`) is refused, if it is. Windows drops trailing dots and spaces
/// from a name, so `nul.` is `nul`, `.. ` or `...` could stand for `..`, and `a.` is not the name
/// it says: a name made only of dots and spaces is refused everywhere, one ending in a dot or space
/// on Windows only, and a device name everywhere. `files.locate` checks every name of a path with this too.
pub(super) fn name_problem(name: &str) -> Option<&'static str> {
    let trimmed = name.trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        return Some("holds a name made only of dots and spaces");
    }
    // Only Windows rewrites such a name; elsewhere `a.` and `a ` are names like any other.
    if cfg!(windows) && trimmed.len() != name.len() {
        return Some("holds a name that ends in a dot or a space");
    }
    if is_device(trimmed) {
        return Some("names a Windows device");
    }
    None
}

/// Whether `name` (without trailing dots and spaces) is one of Windows' reserved device names,
/// with any extension: `CON`, `PRN`, `AUX`, `NUL`, `CONIN$`, `CONOUT$`, `COM1` to `COM9`,
/// `LPT1` to `LPT9` and the superscript `COM¹` to `COM³` and `LPT¹` to `LPT³`.
fn is_device(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    let upper = stem.to_uppercase();
    if matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    for prefix in ["COM", "LPT"] {
        if let Some(rest) = upper.strip_prefix(prefix) {
            let mut chars = rest.chars();
            if let (Some(digit), None) = (chars.next(), chars.next()) {
                return matches!(digit, '1'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}');
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_relative_paths_split_into_names() {
        assert_eq!(components("").unwrap(), Vec::<&str>::new());
        assert_eq!(components("a/b//./c.txt").unwrap(), ["a", "b", "c.txt"]);
        assert!(components("console.txt").is_ok() && components("com10").is_ok());
        assert!(components("COM0").is_ok() && components("a b/c.d").is_ok());
    }

    #[test]
    fn spellings_that_leave_the_root_or_reach_a_device_are_refused() {
        for path in [
            "../a",
            "a/../b",
            "/etc/passwd",
            "//server/share/x",
            r"C:\Windows\x",
            "C:/x",
            r"\\?\C:\x",
            r"\\server\share",
            r"a\b",
            "a.txt:stream",
            "NUL.txt",
            "con",
            "a/CONIN$",
            "CONOUT$.log",
            "COM\u{b9}",
            "LPT\u{b3}.log",
            "nul.",
            "nul ",
            "nul .txt",
            "a/lpt9",
            "...",
            ". ",
            "a/.. ",
            "a\0b",
        ] {
            assert!(components(path).is_err(), "{path:?} should be refused");
        }
    }

    /// Only Windows rewrites a name that ends in a dot or a space.
    #[cfg(windows)]
    #[test]
    fn a_trailing_dot_or_space_is_refused_on_windows() {
        for path in ["a.", "a /b", "dir./x"] {
            assert!(components(path).is_err(), "{path:?} should be refused");
        }
    }

    /// Elsewhere such a name is a name like any other; only dots and spaces alone are refused.
    #[cfg(unix)]
    #[test]
    fn a_trailing_dot_or_space_is_a_name_elsewhere() {
        assert_eq!(components("a.").unwrap(), ["a."]);
        assert_eq!(components("a /b").unwrap(), ["a ", "b"]);
        assert_eq!(components("dir./x").unwrap(), ["dir.", "x"]);
        assert!(components("...").is_err() && components("a/.. ").is_err());
    }
}
