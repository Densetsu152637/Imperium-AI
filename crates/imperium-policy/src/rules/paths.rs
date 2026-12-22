//! `Read` and `Edit` path patterns: gitignore syntax with four anchors.
//!
//! | Pattern        | Anchor                                                      |
//! | -------------- | ----------------------------------------------------------- |
//! | `//path`       | the filesystem root                                         |
//! | `~/path`       | the home folder                                             |
//! | `/path`        | the folder of the scope that holds the rule ([`PathContext::anchor`]) |
//! | `path`, `./p`  | the working directory                                       |
//!
//! Paths are normalised to POSIX form first (`C:\Users\a` becomes `/c/Users/a`). A pattern
//! without a `/` is a name that matches at any depth below the working directory. Names are whole
//! file or folder names (`.env` is not `prod.env`; `*.env` is both). A pattern that names
//! a folder also matches everything under it. A relative pattern with one folder before `/**`
//! (`src/**`) matches only at the working directory in an allow rule and at any depth in a deny
//! or ask rule; an explicit `./` anchors it in every kind of rule.

use crate::permissions::glob;

use super::RuleKind;
use super::resolved::resolved_spelling;

/// The folders a path pattern is resolved against, all already normalised with
/// [`normalise_path`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathContext {
    /// The session's primary working directory.
    pub cwd: String,
    /// The user's home folder.
    pub home: String,
    /// The folder `/path` patterns are relative to: the first folder of the environment for
    /// environment and repository rules, the configuration folder for user rules.
    pub anchor: String,
}

/// A pattern's anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Anchor {
    Root,
    /// A Windows network path (`\\server\share\...`).
    Unc,
    Home,
    Scope,
    Cwd,
    /// A `./` pattern: anchored at the working directory with no depth extension.
    CwdExplicit,
}

/// A parsed `Read` or `Edit` path pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathPattern {
    anchor: Anchor,
    /// The pattern text after the anchor, with `/` separators and no trailing `/`.
    body: String,
}

impl PathPattern {
    /// Parses the text between the parentheses of a `Read(...)` or `Edit(...)` rule.
    ///
    /// # Errors
    ///
    /// Returns a message when the pattern is empty.
    pub fn parse(text: &str) -> Result<Self, String> {
        let raw = text.trim();
        // A Windows path (`C:\Users\a`, `\\?\C:\a`, `\\server\share`) is written in the form a
        // call's path is normalised to, so that a deny written that way matches.
        let bytes = raw.as_bytes();
        let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
        if drive || raw.starts_with("\\\\") {
            let normal = normalise_path_for(raw, true);
            let (anchor, body) = match normal.strip_prefix("//") {
                Some(rest) => (Anchor::Unc, rest),
                None => (Anchor::Root, normal.trim_start_matches('/')),
            };
            return Ok(Self {
                anchor,
                body: body.trim_end_matches('/').to_string(),
            });
        }
        let text = raw.replace('\\', "/");
        let (anchor, body) = if let Some(rest) = text.strip_prefix("//") {
            (Anchor::Root, rest)
        } else if text == "~" {
            (Anchor::Home, "")
        } else if let Some(rest) = text.strip_prefix("~/") {
            (Anchor::Home, rest)
        } else if let Some(rest) = text.strip_prefix('/') {
            (Anchor::Scope, rest)
        } else if let Some(rest) = text.strip_prefix("./") {
            (Anchor::CwdExplicit, rest)
        } else {
            (Anchor::Cwd, text.as_str())
        };
        let body = body.trim_end_matches('/');
        if body.is_empty() && matches!(anchor, Anchor::Cwd | Anchor::CwdExplicit) {
            return Err("a path pattern cannot be empty".to_string());
        }
        Ok(Self {
            anchor,
            body: body.to_string(),
        })
    }

    /// Whether the pattern matches `path` (normalised, absolute). `kind` decides the depth rule
    /// for a one-folder relative pattern. Matching ignores case on Windows.
    #[must_use]
    pub fn matches(&self, path: &str, context: &PathContext, kind: RuleKind) -> bool {
        let fold = cfg!(windows);
        let path = path.trim_end_matches('/');
        let base = |dir: &str| dir.trim_end_matches('/').to_string();
        let candidates: Vec<String> = match self.anchor {
            Anchor::Root => vec![format!("/{}", self.body)],
            Anchor::Unc => vec![format!("//{}", self.body)],
            Anchor::Home => vec![join(&base(&context.home), &self.body)],
            Anchor::Scope => vec![join(&base(&context.anchor), &self.body)],
            Anchor::CwdExplicit => vec![join(&base(&context.cwd), &self.body)],
            Anchor::Cwd => {
                let cwd = base(&context.cwd);
                if !self.body.contains('/') || self.deep_in(kind) {
                    // A name, or a one-folder pattern in a deny or ask rule: any depth.
                    vec![join(&cwd, &self.body), join(&join(&cwd, "**"), &self.body)]
                } else {
                    vec![join(&cwd, &self.body)]
                }
            }
        };
        let covers = |pattern: &str| {
            glob(pattern, path, fold)
                || glob(&format!("{pattern}/**"), path, fold)
                || pattern
                    .strip_suffix("/**")
                    .is_some_and(|folder| glob(folder, path, fold))
        };
        candidates.iter().any(|pattern| {
            let pattern = if self.anchor == Anchor::Unc {
                pattern.clone()
            } else {
                pattern.replace("//", "/")
            };
            // A deny or ask rule also matches by the other spelling of its folder (a link, a
            // short name); an allow rule only as written.
            covers(&pattern)
                || (kind != RuleKind::Allow
                    && resolved_spelling(&pattern).is_some_and(|other| covers(&other)))
        })
    }

    /// A relative `folder/**` pattern in a deny or ask rule matches the folder at any depth.
    fn deep_in(&self, kind: RuleKind) -> bool {
        kind != RuleKind::Allow
            && self
                .body
                .strip_suffix("/**")
                .is_some_and(|folder| !folder.contains('/') && !folder.is_empty())
    }
}

fn join(base: &str, rest: &str) -> String {
    if rest.is_empty() {
        base.to_string()
    } else {
        format!("{base}/{rest}")
    }
}

/// `path` in POSIX form: `/` separators, a Windows drive as `/c/...`, and `.` and `..`
/// segments folded away without touching the disk (resolving symbolic links is the caller's
/// job). A relative path stays relative. On Windows the `\\?\` and `\\.\` prefixes go,
/// `\\?\UNC\server\share` and `\\server\share` become `//server/share`, and the trailing dots
/// and spaces of each segment are dropped, as Windows drops them.
#[must_use]
pub fn normalise_path(path: &str) -> String {
    normalise_path_for(path, cfg!(windows))
}

/// [`normalise_path`] for a chosen platform: `windows` applies the Windows-only rules.
#[must_use]
pub fn normalise_path_for(path: &str, windows: bool) -> String {
    let mut text = path.trim().replace('\\', "/");
    let mut unc = false;
    if windows {
        for prefix in ["//?/", "//./"] {
            if let Some(rest) = text.strip_prefix(prefix) {
                text = rest.to_string();
                if text.len() >= 4 && text[..4].eq_ignore_ascii_case("unc/") {
                    text = format!("//{}", &text[4..]);
                } else if !(text.len() >= 2
                    && text.as_bytes()[0].is_ascii_alphabetic()
                    && text.as_bytes()[1] == b':')
                {
                    // `GLOBALROOT`, `Volume{GUID}` and other device paths: kept apart, under
                    // `//?/`, where no allow rule matches and every call asks.
                    return format!("//?/{}", text.trim_start_matches('/'));
                }
                break;
            }
        }
        unc = text.starts_with("//") && !text.starts_with("///");
    }
    let bytes = text.as_bytes();
    let (prefix, rest) = if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        (
            format!("/{}", (bytes[0] as char).to_ascii_lowercase()),
            text[2..].to_string(),
        )
    } else {
        (String::new(), text.clone())
    };
    let absolute = !prefix.is_empty() || rest.starts_with('/');
    let mut segments: Vec<&str> = Vec::new();
    for segment in rest.split('/') {
        let segment = if windows && segment != "." && segment != ".." {
            segment.trim_end_matches(['.', ' '])
        } else {
            segment
        };
        match segment {
            "" | "." => {}
            ".." => {
                if segments.last().is_some_and(|last| *last != "..") {
                    segments.pop();
                } else if !absolute {
                    segments.push("..");
                }
            }
            other => segments.push(other),
        }
    }
    let body = segments.join("/");
    if unc {
        format!("//{body}")
    } else if absolute {
        format!("{prefix}/{body}")
    } else {
        body
    }
}

/// Whether a normalised path is a UNC path (`//server/share/...`) or a device path
/// (`//?/...`). An allow rule never matches one.
#[must_use]
pub fn is_network_or_device(path: &str) -> bool {
    path.starts_with("//")
}

/// Whether a normalised path is a device path (`//?/GLOBALROOT/...`, `//?/Volume{...}/...`):
/// what it names cannot be told from the text, so a call on it asks.
#[must_use]
pub fn is_device(path: &str) -> bool {
    path.starts_with("//?/")
}

/// The local path a UNC administrative share names: `//localhost/c$/Users/a` and
/// `//127.0.0.1/C$/Users/a` are `/c/Users/a` on this machine, whatever the host is called.
/// Deny and ask rules try this form too.
#[must_use]
pub fn admin_share_target(path: &str) -> Option<String> {
    let rest = path.strip_prefix("//")?;
    let mut segments = rest.split('/');
    let _host = segments.next()?;
    let share = segments.next()?;
    let letter = share.strip_suffix('$')?;
    if letter.len() != 1 || !letter.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let tail: Vec<&str> = segments.collect();
    Some(format!(
        "/{}/{}",
        letter.to_ascii_lowercase(),
        tail.join("/")
    ))
}

/// `path` without alternate data streams (`a.txt:stream:$DATA` is `a.txt`), and whether it
/// named one. Windows opens the stream's file, so deny and ask rules match the file, and an
/// allow rule never matches a path that names a stream.
#[must_use]
pub fn strip_streams(path: &str) -> (String, bool) {
    if !path.contains(':') {
        return (path.to_string(), false);
    }
    let segments: Vec<&str> = path
        .split('/')
        .map(|segment| segment.split(':').next().unwrap_or(segment))
        .collect();
    (segments.join("/"), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> PathContext {
        PathContext {
            cwd: "/work/app".into(),
            home: "/home/alice".into(),
            anchor: "/work/app".into(),
        }
    }

    fn hit(pattern: &str, path: &str, kind: RuleKind) -> bool {
        PathPattern::parse(pattern)
            .unwrap()
            .matches(path, &context(), kind)
    }

    #[test]
    fn the_four_anchors() {
        assert!(hit("//etc/passwd", "/etc/passwd", RuleKind::Deny));
        assert!(!hit("//etc/passwd", "/work/app/etc/passwd", RuleKind::Deny));
        assert!(hit(
            "~/Documents/*.pdf",
            "/home/alice/Documents/a.pdf",
            RuleKind::Allow
        ));
        assert!(!hit(
            "~/Documents/*.pdf",
            "/home/alice/Documents/sub/a.pdf",
            RuleKind::Allow
        ));
        assert!(hit("/src/**/*.ts", "/work/app/src/a/b.ts", RuleKind::Allow));
        assert!(hit("/src/**/*.ts", "/work/app/src/b.ts", RuleKind::Allow));
        assert!(!hit("/src/**/*.ts", "/src/b.ts", RuleKind::Allow));
        assert!(hit("*.env", "/work/app/prod.env", RuleKind::Deny));
        assert!(hit("./notes.md", "/work/app/notes.md", RuleKind::Allow));
    }

    #[test]
    fn a_single_slash_is_the_scope_anchor_not_the_root() {
        let mut ctx = context();
        ctx.anchor = "/home/alice/.config/imperium".into();
        let pattern = PathPattern::parse("/secrets/**").unwrap();
        assert!(pattern.matches(
            "/home/alice/.config/imperium/secrets/k",
            &ctx,
            RuleKind::Deny
        ));
        assert!(!pattern.matches("/secrets/k", &ctx, RuleKind::Deny));
    }

    #[test]
    fn bare_names_match_at_any_depth_below_the_working_directory() {
        for pattern in [".env", "**/.env"] {
            assert!(hit(pattern, "/work/app/.env", RuleKind::Deny), "{pattern}");
            assert!(
                hit(pattern, "/work/app/a/b/.env", RuleKind::Deny),
                "{pattern}"
            );
            assert!(!hit(pattern, "/work/.env", RuleKind::Deny), "{pattern}");
            assert!(!hit(pattern, "/other/.env", RuleKind::Deny), "{pattern}");
        }
        assert!(hit("//**/.env", "/other/.env", RuleKind::Deny));
        assert!(hit("//**/.env", "/.env", RuleKind::Deny));
    }

    #[test]
    fn names_are_whole_file_and_folder_names_in_every_kind_of_rule() {
        for kind in [RuleKind::Allow, RuleKind::Ask, RuleKind::Deny] {
            for pattern in [".env", "**/.env", "//**/.env"] {
                assert!(hit(pattern, "/work/app/a/.env", kind), "{pattern}");
                assert!(!hit(pattern, "/work/app/prod.env", kind), "{pattern}");
                assert!(!hit(pattern, "/work/app/a/prod.env", kind), "{pattern}");
            }
            for pattern in ["*.env", "**/*.env", "//**/*.env"] {
                assert!(hit(pattern, "/work/app/.env", kind), "{pattern}");
                assert!(hit(pattern, "/work/app/a/prod.env", kind), "{pattern}");
            }
            for pattern in ["src/**", "**/src/**", "src"] {
                assert!(hit(pattern, "/work/app/src/a.rs", kind), "{pattern}");
                assert!(!hit(pattern, "/work/app/my-src/a.rs", kind), "{pattern}");
            }
        }
    }

    #[test]
    fn one_folder_patterns_are_deeper_in_deny_and_ask_than_in_allow() {
        let top = "/work/app/src/app.ts";
        let nested = "/work/app/vendor/pkg/src/lib.js";
        assert!(hit("src/**", top, RuleKind::Allow));
        assert!(!hit("src/**", nested, RuleKind::Allow));
        assert!(hit("src/**", top, RuleKind::Deny));
        assert!(hit("src/**", nested, RuleKind::Deny));
        assert!(hit("src/**", nested, RuleKind::Ask));
        assert!(hit("/src/**", top, RuleKind::Deny));
        assert!(!hit("/src/**", nested, RuleKind::Deny));
        assert!(hit("**/src/**", top, RuleKind::Allow));
        assert!(hit("**/src/**", nested, RuleKind::Allow));
        assert!(hit(
            "src/components/**",
            "/work/app/src/components/a",
            RuleKind::Deny
        ));
        assert!(!hit(
            "src/components/**",
            "/work/app/x/src/components/a",
            RuleKind::Deny
        ));
        // An explicit `./` anchors the pattern in a deny rule too.
        assert!(!hit("./src/**", nested, RuleKind::Deny));
    }

    #[test]
    fn a_folder_pattern_covers_what_is_under_it() {
        assert!(hit("secrets", "/work/app/secrets/key.pem", RuleKind::Deny));
        assert!(hit("//tmp/scratch/", "/tmp/scratch/a/b", RuleKind::Allow));
    }

    #[test]
    fn windows_paths_are_normalised_to_posix() {
        assert_eq!(normalise_path(r"C:\Users\alice"), "/c/Users/alice");
        assert_eq!(normalise_path("c:/Users/./alice/../bob"), "/c/Users/bob");
        assert_eq!(normalise_path("/a/b/../../.."), "/");
        assert_eq!(normalise_path("../x/./y"), "../x/y");
        let ctx = PathContext {
            cwd: "/c/work".into(),
            home: "/c/Users/alice".into(),
            anchor: "/c/work".into(),
        };
        let any_drive = PathPattern::parse("//**/.env").unwrap();
        assert!(any_drive.matches(&normalise_path(r"D:\x\.env"), &ctx, RuleKind::Deny));
        let one_drive = PathPattern::parse("//c/**/.env").unwrap();
        assert!(one_drive.matches(&normalise_path(r"C:\a\b\.env"), &ctx, RuleKind::Deny));
        assert!(!one_drive.matches(&normalise_path(r"D:\a\.env"), &ctx, RuleKind::Deny));
    }

    #[test]
    fn an_empty_pattern_is_an_error() {
        assert!(PathPattern::parse("  ").is_err());
        assert!(PathPattern::parse("./").is_err());
    }

    #[test]
    fn windows_prefixes_unc_and_trailing_dots() {
        let n = |p: &str| normalise_path_for(p, true);
        assert_eq!(n(r"\\?\C:\Users\a\x"), "/c/Users/a/x");
        assert_eq!(n(r"\\.\C:\Users\a"), "/c/Users/a");
        assert_eq!(n(r"\\?\UNC\server\share\f"), "//server/share/f");
        assert_eq!(n(r"\\server\share\dir\..\f"), "//server/share/f");
        assert_eq!(n(r"C:\Users\a\.ssh. \id_rsa."), "/c/Users/a/.ssh/id_rsa");
        assert_eq!(n(r"C:\a\...\b"), "/c/a/b");
        assert_eq!(n(r"C:\a\..\b"), "/c/b");
        // Off Windows these are ordinary characters.
        assert_eq!(normalise_path_for("/a/b./c", false), "/a/b./c");
    }

    #[test]
    fn streams_are_stripped_for_matching_and_flagged() {
        assert_eq!(
            strip_streams("/c/a/.env::$DATA"),
            ("/c/a/.env".to_string(), true)
        );
        assert_eq!(
            strip_streams("/c/a/b.txt:s"),
            ("/c/a/b.txt".to_string(), true)
        );
        assert_eq!(
            strip_streams("/c/a/b.txt"),
            ("/c/a/b.txt".to_string(), false)
        );
        assert_eq!(strip_streams("/c/a:s/b"), ("/c/a/b".to_string(), true));
    }

    #[test]
    fn drive_letter_and_unc_patterns_match_normalised_paths() {
        let ctx = PathContext {
            cwd: "/c/work".into(),
            home: "/c/Users/alice".into(),
            anchor: "/c/work".into(),
        };
        let deny = PathPattern::parse(r"C:\Users\a\.ssh\**").unwrap();
        assert!(deny.matches("/c/Users/a/.ssh/id_rsa", &ctx, RuleKind::Deny));
        assert!(deny.matches("/c/Users/a/.ssh", &ctx, RuleKind::Deny));
        assert!(!deny.matches("/c/Users/b/.ssh/id_rsa", &ctx, RuleKind::Deny));
        let lower = PathPattern::parse("c:/Users/a/.env").unwrap();
        assert!(lower.matches("/c/Users/a/.env", &ctx, RuleKind::Deny));
        let verbatim = PathPattern::parse(r"\\?\C:\Users\a\k").unwrap();
        assert!(verbatim.matches("/c/Users/a/k", &ctx, RuleKind::Deny));
        let unc = PathPattern::parse(r"\\server\share\**").unwrap();
        assert!(unc.matches("//server/share/x/y", &ctx, RuleKind::Deny));
        assert!(!unc.matches("/server/share/x", &ctx, RuleKind::Deny));
        assert!(!unc.matches("//server/other/x", &ctx, RuleKind::Deny));
    }

    #[test]
    fn device_paths_and_admin_shares() {
        let n = |p: &str| normalise_path_for(p, true);
        assert_eq!(n(r"\\?\GLOBALROOT\Device\x"), "//?/GLOBALROOT/Device/x");
        assert!(is_device(&n(r"\\?\Volume{1}\x")));
        assert!(!is_device(&n(r"\\?\C:\x")));
        assert!(is_network_or_device("//server/share"));
        assert!(!is_network_or_device("/c/x"));
        assert_eq!(
            admin_share_target("//localhost/c$/Users/a").as_deref(),
            Some("/c/Users/a")
        );
        assert_eq!(admin_share_target("//h/D$/").as_deref(), Some("/d/"));
        assert_eq!(admin_share_target("//h/share/x"), None);
        assert_eq!(admin_share_target("//h/cc$/x"), None);
        assert_eq!(admin_share_target("/c/x"), None);
    }
}
