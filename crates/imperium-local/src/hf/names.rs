//! Checks and encoding of repository names and paths.

use super::error::HfError;

/// Repository ids are `owner/name`, each of letters, digits, `-`, `_`, and `.`.
pub(super) fn check_repo(repo: &str) -> Result<(), HfError> {
    let part = |text: &str| {
        !text.is_empty()
            && text != "."
            && text != ".."
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    match repo.split_once('/') {
        Some((owner, name)) if part(owner) && part(name) => Ok(()),
        _ => Err(HfError::InvalidRepo(repo.into())),
    }
}

/// Paths come from the server, so each must stay inside the download folder.
pub(super) fn check_path(repo: &str, path: &str) -> Result<(), HfError> {
    let safe = !path.is_empty()
        && !path.contains(['\\', ':', '\0'])
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..");
    if safe {
        Ok(())
    } else {
        Err(HfError::UnsafePath {
            repo: repo.into(),
            path: path.into(),
        })
    }
}

/// Percent-encodes everything but unreserved characters, so a revision such as `refs/pr/1`
/// stays one path segment.
pub(super) fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}
