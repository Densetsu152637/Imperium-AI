//! The resolved spellings of a deny or ask path pattern.
//!
//! The path a call names is resolved (links, junctions and Windows short names followed)
//! before it is matched, but a pattern is written by a person, who may name the same folder
//! another way: `C:/Users/RUNNER~1/...`, a junction, or `/tmp` on macOS (a link to
//! `/private/tmp`). Compared only as written, such a deny rule would never match and the call
//! would go through. So a deny or ask rule also matches by the folder its pattern starts with
//! (the part before the first glob character) resolved on disk; when that folder cannot be
//! resolved the rule still matches as written, so it fails closed.
//!
//! An allow rule is never resolved: it matches only as written. Its folder would be resolved
//! at every match, so resolving it would let anyone who can replace that folder (or a parent)
//! with a link redirect the allow anywhere. An allow written through a link matches nothing and
//! the call asks. A link inside the glob part of a pattern (`/a/*/link/**`) is not resolved.

use std::path::Path;

use super::normalise_path;
use crate::permissions::aliases::resolve_folder;

/// The other spelling of a normalised, absolute `pattern` (as [`normalise_path`] writes it,
/// possibly with glob characters): its literal folder resolved on disk, with the rest of the
/// pattern after it. `None` when the pattern is relative, nothing but the root exists, resolving
/// fails, or the resolved spelling is the same.
#[must_use]
pub fn resolved_spelling(pattern: &str) -> Option<String> {
    if !pattern.starts_with('/') {
        return None;
    }
    let (folder, rest) = match pattern.find(['*', '?']) {
        Some(glob) => pattern[..glob]
            .rfind('/')
            .map(|cut| pattern.split_at(cut))?,
        None => (pattern, ""),
    };
    let folder = folder.trim_end_matches('/');
    if folder.is_empty() {
        return None;
    }
    let real = resolve_folder(Path::new(&native(folder)))?;
    let resolved = normalise_path(&real.display().to_string());
    let spelling = format!("{}{rest}", resolved.trim_end_matches('/'));
    (spelling != pattern).then_some(spelling)
}

/// A normalised folder in the form the file system takes: on Windows `/c/Users` is `c:/Users`.
fn native(folder: &str) -> String {
    if cfg!(windows) {
        let bytes = folder.as_bytes();
        if bytes.len() >= 2
            && bytes[0] == b'/'
            && bytes[1].is_ascii_alphabetic()
            && (bytes.len() == 2 || bytes[2] == b'/')
        {
            return format!("{}:{}", bytes[1] as char, &folder[2..]);
        }
    }
    folder.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relative_pattern_has_no_other_spelling() {
        assert_eq!(resolved_spelling("src/**"), None);
    }

    #[test]
    fn a_missing_folder_with_only_the_root_existing_has_none() {
        assert_eq!(resolved_spelling("/no-such-root-folder/**"), None);
    }

    #[test]
    fn a_link_to_a_folder_gives_the_resolved_spelling() {
        let dir = std::env::temp_dir().join(format!("imperium-resolved-{}", std::process::id()));
        let real = dir.join("real");
        std::fs::create_dir_all(&real).unwrap();
        let link = dir.join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, &link).unwrap();
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(&real)
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        }
        let written = normalise_path(&link.display().to_string());
        let resolved = normalise_path(&real.canonicalize().unwrap().display().to_string());
        assert_eq!(
            resolved_spelling(&format!("{written}/**")),
            Some(format!("{resolved}/**"))
        );
        // A deny or ask rule written through the link matches the resolved path; an allow rule
        // matches only as written.
        let pattern = super::super::paths::PathPattern::parse(&format!(
            "//{}/**",
            written.trim_start_matches('/')
        ))
        .unwrap();
        let context = super::super::PathContext {
            cwd: resolved.clone(),
            home: resolved.clone(),
            anchor: resolved.clone(),
        };
        let target = format!("{resolved}/a.txt");
        assert!(pattern.matches(&target, &context, super::super::RuleKind::Deny));
        assert!(pattern.matches(&target, &context, super::super::RuleKind::Ask));
        assert!(!pattern.matches(&target, &context, super::super::RuleKind::Allow));
        assert!(pattern.matches(
            &format!("{written}/a.txt"),
            &context,
            super::super::RuleKind::Allow
        ));
        std::fs::remove_dir_all(&dir).ok();
    }
}
