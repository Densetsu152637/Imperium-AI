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
//! without a `/` is a name that matches at any depth below the working directory. A pattern that
//! names a folder also matches everything under it. A relative pattern with one folder before
//! `/**` (`src/**`) matches only at the working directory in an allow rule and at any depth in a
//! deny or ask rule; an explicit `./` anchors it in every kind of rule.

use crate::permissions::glob;

use super::RuleKind;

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
        let text = text.trim().replace('\\', "/");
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
        candidates.iter().any(|pattern| {
            let pattern = pattern.replace("//", "/");
            glob(&pattern, path, fold) || glob(&format!("{pattern}/**"), path, fold)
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
/// job). A relative path stays relative.
#[must_use]
pub fn normalise_path(path: &str) -> String {
    let path = path.trim().replace('\\', "/");
    let bytes = path.as_bytes();
    let (prefix, rest) = if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        (
            format!("/{}", (bytes[0] as char).to_ascii_lowercase()),
            path[2..].to_string(),
        )
    } else {
        (String::new(), path.clone())
    };
    let absolute = !prefix.is_empty() || rest.starts_with('/');
    let mut segments: Vec<&str> = Vec::new();
    for segment in rest.split('/') {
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
    if absolute {
        format!("{prefix}/{body}")
    } else {
        body
    }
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
}
