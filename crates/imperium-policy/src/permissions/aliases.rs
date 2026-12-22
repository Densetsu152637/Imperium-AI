//! Other spellings of a rule's absolute path pattern.
//!
//! The target a rule is matched against is resolved (links, junctions and Windows short names
//! followed, Windows' `\\?\` prefix dropped), but a pattern is written by a person, who may name
//! the same folder another way: `C:/Users/RUNNER~1/...`, a junction, or `/tmp` on macOS (a link
//! to `/private/tmp`). Compared only as written, such a deny rule would never match and the call
//! would go through. So for a deny or ask rule the folder a pattern starts with (the part
//! before its first glob character) is resolved on disk too, and the rule matches when either
//! spelling matches; when the folder cannot be resolved it still matches as written, so it
//! fails closed.
//!
//! An allow rule is never resolved: it matches only as written (a `\\?\` prefix aside). Its
//! folder is resolved at every match, so resolving it would let anyone who can replace that
//! folder (or a parent) with a link redirect the allow anywhere. An allow written through a
//! link therefore matches nothing, and the call asks.
//!
//! A link inside the glob part of a deny pattern (`C:/a/*/link/**`) is not resolved.

use std::path::{Component, Path};

use imperium_api::{PermissionRule, RuleAction};

use super::{expand_home, is_absolute_pattern, path_matches};

/// Whether `rule`'s path pattern matches a file tool's target (`absolute` is the resolved path
/// with `/` separators, `relative` the path below the working directory, if inside it).
pub(super) fn rule_path_matches(
    rule: &PermissionRule,
    absolute: &str,
    relative: Option<&str>,
) -> bool {
    let blocks = rule.action != RuleAction::Allow;
    let written = expand_home(&rule.pattern).replace('\\', "/");
    let written = written.trim().trim_start_matches("./");
    if !is_absolute_pattern(written) {
        return path_matches(written, absolute, relative, blocks);
    }
    let plain = without_verbatim(written);
    let as_written = path_matches(written, absolute, relative, blocks)
        || path_matches(&plain, absolute, None, blocks);
    if as_written || !blocks {
        return as_written;
    }
    resolved_spellings(&plain)
        .iter()
        .any(|pattern| path_matches(pattern, absolute, None, blocks))
}

/// `path` (with `/` separators) without Windows' verbatim prefix: `//?/C:/x` becomes `C:/x` and
/// `//?/UNC/server/share` becomes `//server/share`. Other paths are returned unchanged.
fn without_verbatim(path: &str) -> String {
    match path.strip_prefix("//?/") {
        Some(unc) if unc.starts_with("UNC/") => format!("//{}", &unc["UNC/".len()..]),
        Some(local) => local.to_string(),
        None => path.to_string(),
    }
}

/// The resolved spellings of an absolute `pattern` (home expanded, `/` separators, no verbatim
/// prefix): its literal
/// folder resolved on disk, with the rest of the pattern after it. The folder is the part
/// before the first glob character, cut back to a whole segment (the whole pattern when it has
/// no glob). When that folder does not exist, its nearest existing parent is resolved and the
/// missing segments appended. Empty when nothing but the root exists, or when resolving fails.
/// A UNC share yields both its `//server/share` and its `//?/UNC/server/share` spelling.
fn resolved_spellings(pattern: &str) -> Vec<String> {
    let (folder, rest) = match pattern.find(['*', '?']) {
        Some(glob) => match pattern[..glob].rfind('/') {
            Some(cut) => pattern.split_at(cut),
            None => return Vec::new(),
        },
        None => (pattern, ""),
    };
    let folder = folder.trim_end_matches('/');
    let Some(real) = resolve_folder(Path::new(folder)) else {
        return Vec::new();
    };
    let shown = real.display().to_string().replace('\\', "/");
    let plain = without_verbatim(&shown);
    let spellings = if shown.starts_with("//?/UNC/") {
        vec![plain, shown]
    } else {
        vec![plain]
    };
    spellings
        .into_iter()
        .map(|spelling| format!("{}{rest}", spelling.trim_end_matches('/')))
        .collect()
}

/// `folder` with its nearest existing ancestor below the root resolved, and the missing
/// segments after it appended. `None` when only the root exists, when a missing segment is not
/// a plain name (`..`), or when resolving fails.
pub(crate) fn resolve_folder(folder: &Path) -> Option<std::path::PathBuf> {
    let mut existing = folder;
    let mut missing = Vec::new();
    while !existing.exists() {
        missing.push(existing.file_name()?);
        existing = existing.parent()?;
    }
    // The root (or a bare drive) is never a link, and resolving it alone would only respell a
    // pattern such as `/work` as `C:/work`.
    existing.file_name()?;
    let mut real = existing.canonicalize().ok()?;
    for name in missing.into_iter().rev() {
        if !matches!(
            Path::new(name).components().next(),
            Some(Component::Normal(_))
        ) {
            return None;
        }
        real.push(name);
    }
    Some(real)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn rule(pattern: &str, action: RuleAction) -> PermissionRule {
        PermissionRule {
            tool: "*".into(),
            pattern: pattern.into(),
            action,
        }
    }

    /// A path as the file tools and the folder requests hand it to rules: resolved, without the
    /// verbatim prefix, `/` separators.
    fn target(path: &Path) -> String {
        let shown = path.canonicalize().unwrap().display().to_string();
        let shown = match shown.strip_prefix(r"\\?\") {
            Some(rest) if !rest.starts_with("UNC") => rest.to_string(),
            _ => shown,
        };
        shown.replace('\\', "/")
    }

    fn written(path: &Path) -> String {
        path.display().to_string().replace('\\', "/")
    }

    /// Makes `link` name the folder `real`: a junction on Windows (no privilege needed), a
    /// symbolic link elsewhere.
    fn link_folder(real: &Path, link: &Path) {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let status = std::process::Command::new("cmd")
                .raw_arg(format!(
                    "/c mklink /J \"{}\" \"{}\"",
                    link.display(),
                    real.display()
                ))
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "mklink /J failed");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(real, link).unwrap();
    }

    /// A temporary folder holding `real/a`, `other/a` and `link`, a link to `real`.
    fn layout() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let (real, other, link) = (
            dir.path().join("real"),
            dir.path().join("other"),
            dir.path().join("link"),
        );
        for folder in [&real, &other] {
            std::fs::create_dir_all(folder.join("a")).unwrap();
        }
        link_folder(&real, &link);
        (dir, real, other, link)
    }

    #[test]
    fn a_deny_written_through_a_link_denies_the_resolved_folder() {
        let (_dir, real, other, link) = layout();
        let (link, real, other) = (written(&link), target(&real), target(&other));
        // Each pattern through the link, the resolved path it covers, and the same place in a
        // folder it does not cover.
        let cases = [
            (format!("{link}/**"), "/a"),
            (format!("{link}/a"), "/a"),
            (format!("{link}/*/x"), "/a/x"),
            (format!("{link}/missing/**"), "/missing/f"),
        ];
        for action in [RuleAction::Deny, RuleAction::Ask] {
            for (pattern, below) in &cases {
                let rule = rule(pattern, action);
                let real_path = format!("{real}{below}");
                let other_path = format!("{other}{below}");
                assert!(rule_path_matches(&rule, &real_path, None), "{pattern}");
                assert!(!rule_path_matches(&rule, &other_path, None), "{pattern}");
            }
        }
    }

    #[test]
    fn a_deny_written_resolved_denies_a_request_through_the_link() {
        let (_dir, real, _other, link) = layout();
        let deny = rule(&format!("{}/**", written(&real)), RuleAction::Deny);
        // The request names the link; the target handed to the rules is resolved.
        assert!(rule_path_matches(&deny, &target(&link.join("a")), None));
    }

    #[test]
    fn an_allow_written_through_a_link_allows_nothing() {
        let (_dir, real, other, link) = layout();
        let allow = rule(&format!("{}/**", written(&link)), RuleAction::Allow);
        // Targets are resolved, so an allow written through a link matches none: the call asks.
        assert!(!rule_path_matches(&allow, &target(&link.join("a")), None));
        assert!(!rule_path_matches(&allow, &target(&real.join("a")), None));
        assert!(!rule_path_matches(&allow, &target(&other.join("a")), None));
        // Written resolved, it allows its folder.
        let allow = rule(&format!("{}/**", target(&real)), RuleAction::Allow);
        assert!(rule_path_matches(&allow, &target(&link.join("a")), None));
    }

    #[test]
    fn an_allowed_folder_relinked_elsewhere_allows_nothing_there() {
        let dir = tempfile::tempdir().unwrap();
        let (allowed, elsewhere) = (dir.path().join("allowed"), dir.path().join("elsewhere"));
        std::fs::create_dir_all(&allowed).unwrap();
        std::fs::create_dir_all(elsewhere.join("secret")).unwrap();
        let allow = rule(&format!("{}/**", target(&allowed)), RuleAction::Allow);
        // The folder is replaced by a link after the rule was written.
        std::fs::remove_dir(&allowed).unwrap();
        link_folder(&elsewhere, &allowed);
        for path in [allowed.join("secret"), elsewhere.join("secret")] {
            assert!(!rule_path_matches(&allow, &target(&path), None), "{path:?}");
        }
    }

    #[test]
    fn a_verbatim_prefix_is_dropped_before_matching() {
        assert_eq!(without_verbatim("//?/C:/x/**"), "C:/x/**");
        assert_eq!(without_verbatim("//?/UNC/srv/share/x"), "//srv/share/x");
        assert_eq!(without_verbatim("/tmp/x"), "/tmp/x");
        let (_dir, real, _other, link) = layout();
        let deny = rule(&format!(r"\\?\{}\**", link.display()), RuleAction::Deny);
        assert!(rule_path_matches(&deny, &target(&real.join("a")), None));
        let allow = rule(&format!(r"\\?\{}\**", target(&real)), RuleAction::Allow);
        assert!(rule_path_matches(&allow, &target(&real.join("a")), None));
    }

    #[test]
    fn a_deny_that_cannot_be_resolved_still_matches_as_written() {
        let deny = rule("/no-such-root-folder/secret/**", RuleAction::Deny);
        assert!(resolved_spellings("/no-such-root-folder/secret/**").is_empty());
        assert!(rule_path_matches(
            &deny,
            "/no-such-root-folder/secret/x",
            None
        ));
        let allow = rule("/no-such-root-folder/**", RuleAction::Allow);
        assert!(rule_path_matches(&allow, "/no-such-root-folder/x", None));
    }

    #[test]
    fn a_missing_parent_segment_is_never_resolved_through() {
        let dir = tempfile::tempdir().unwrap();
        let pattern = format!("{}/missing/../x", written(dir.path()));
        assert!(resolved_spellings(&pattern).is_empty());
    }

    #[test]
    fn relative_and_name_patterns_are_unchanged() {
        let deny = rule("*.pem", RuleAction::Deny);
        assert!(rule_path_matches(&deny, "/p/keys/a.pem", None));
        let allow = rule("src/**", RuleAction::Allow);
        assert!(rule_path_matches(&allow, "/p/src/a.rs", Some("src/a.rs")));
        assert!(!rule_path_matches(&allow, "/p/src/a.rs", None));
    }
}
