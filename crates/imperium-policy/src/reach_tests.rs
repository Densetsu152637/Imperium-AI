//! What path rules reach: a deny or ask rule covers every path it covered before allow
//! rules became exact, compared with the matcher of that time, and an allow rule covers whole names
//! only.

use imperium_api::glob::{exact, wide};
use imperium_api::{PermissionRule, RuleAction};

use crate::permissions::{Target, evaluate};
use crate::rules::paths::PathPattern;
use crate::rules::{PathContext, RuleKind};

/// The matcher all rules shared before, unchanged, as the reference.
fn before(pattern: &str, text: &str, fold: bool) -> bool {
    let normalize = |s: &str| -> Vec<char> {
        if fold {
            s.chars().flat_map(char::to_lowercase).collect()
        } else {
            s.chars().collect()
        }
    };
    let pattern = normalize(pattern);
    let text = normalize(text);
    // matches[i][j]: pattern[i..] matches text[j..].
    let (p, t) = (pattern.len(), text.len());
    let mut matches = vec![vec![false; t + 1]; p + 1];
    matches[p][t] = true;
    for i in (0..p).rev() {
        let double = pattern[i] == '*' && pattern.get(i + 1) == Some(&'*');
        for j in (0..=t).rev() {
            matches[i][j] = match pattern[i] {
                '*' if double => {
                    // `**` (and a following `/`, so `a/**/b` matches `a/b`) matches any run.
                    let next = if pattern.get(i + 2) == Some(&'/') {
                        i + 3
                    } else {
                        i + 2
                    };
                    matches[i + 2][j]
                        || (next != i + 2 && matches[next][j])
                        || (j < t && matches[i][j + 1])
                }
                '*' => {
                    // The second star of a `**` is handled by the first.
                    if i > 0 && pattern[i - 1] == '*' {
                        matches[i + 1][j]
                    } else {
                        matches[i + 1][j] || (j < t && text[j] != '/' && matches[i][j + 1])
                    }
                }
                '?' => j < t && text[j] != '/' && matches[i + 1][j + 1],
                c => j < t && text[j] == c && matches[i + 1][j + 1],
            };
        }
    }
    matches[0][0]
}

const BLOCKING: [RuleKind; 2] = [RuleKind::Ask, RuleKind::Deny];

/// Lower case only, so that the reference and the rules agree on every system.
const PATHS: &[&str] = &[
    "/work/app/.env",
    "/work/app/prod.env",
    "/work/app/a/.env",
    "/work/app/a/prod.env",
    "/work/app/.env.local",
    "/work/app/.env/x",
    "/work/.env",
    "/other/prod.env",
    "/work/app/src",
    "/work/app/src/a.rs",
    "/work/app/my-src/a.rs",
    "/work/app/x/src/a.rs",
    "/work/app/x/my-src/y/a.rs",
    "/work/app/src-old/a.rs",
    "/work/app/secrets",
    "/work/app/old-secrets/key",
    "/work/app/x/secrets/key",
    "/work/app/keys/a.pem",
    "/work/app/a/b",
    "/work/app/a/x/b",
    "/work/app/a/x/my-b",
    "/work/app/ab",
    "/work/scope/build/x",
    "/work/scope/my-build/x",
    "c:/none/x/.env",
    "c:/none/x/prod.env",
    "/",
];

fn context() -> PathContext {
    PathContext {
        cwd: "/work/app".into(),
        home: "/none/home".into(),
        anchor: "/work/scope".into(),
    }
}

fn hit(pattern: &str, path: &str, kind: RuleKind) -> bool {
    PathPattern::parse(pattern)
        .unwrap()
        .matches(path, &context(), kind)
}

#[test]
fn deny_and_ask_rules_cover_every_path_they_covered_before() {
    // A pattern as written, and the absolute patterns it stands for in a deny or ask rule.
    let table: &[(&str, &[&str])] = &[
        (".env", &["/work/app/.env", "/work/app/**/.env"]),
        ("**/.env", &["/work/app/**/.env"]),
        (r"**\.env", &["/work/app/**/.env"]),
        ("//**/.env", &["/**/.env"]),
        ("*.env", &["/work/app/*.env", "/work/app/**/*.env"]),
        ("src/**", &["/work/app/src/**", "/work/app/**/src/**"]),
        (r"src\**", &["/work/app/src/**", "/work/app/**/src/**"]),
        ("**/src/**", &["/work/app/**/src/**"]),
        ("./src/**", &["/work/app/src/**"]),
        (r".\src\**", &["/work/app/src/**"]),
        ("secrets", &["/work/app/secrets", "/work/app/**/secrets"]),
        ("secrets/", &["/work/app/secrets", "/work/app/**/secrets"]),
        ("*.pem", &["/work/app/*.pem", "/work/app/**/*.pem"]),
        ("a/**/b", &["/work/app/a/**/b"]),
        (r"a\**\b", &["/work/app/a/**/b"]),
        ("a/**/", &["/work/app/a/**", "/work/app/**/a/**"]),
        ("/build/**", &["/work/scope/build/**"]),
    ];
    for (pattern, stands_for) in table {
        for path in PATHS {
            let covered = stands_for.iter().any(|full| {
                before(full, path, false)
                    || before(&format!("{full}/**"), path, false)
                    || full
                        .strip_suffix("/**")
                        .is_some_and(|folder| before(folder, path, false))
            });
            for kind in BLOCKING {
                assert_eq!(hit(pattern, path, kind), covered, "{pattern} on {path}");
            }
        }
    }
    for (pattern, path) in [
        (".env", "/work/app/prod.env"),
        ("**/.env", "/work/app/a/prod.env"),
        ("src/**", "/work/app/x/my-src/y/a.rs"),
        ("secrets", "/work/app/old-secrets/key"),
    ] {
        for kind in BLOCKING {
            assert!(hit(pattern, path, kind), "{pattern} covers {path}");
        }
    }
    assert!(!hit("./src/**", "/work/app/my-src/a.rs", RuleKind::Deny));
}

#[test]
fn older_deny_and_ask_rules_cover_every_path_they_covered_before() {
    let patterns = [
        ".env",
        "**/.env",
        r"**\.env",
        "src/**",
        "./src/**",
        r"src\**",
        "secrets",
        "a/**/b",
        "a/**/",
        "c:/none/**/.env",
        r"c:\none\**",
        "/work/**/b",
    ];
    for pattern in patterns {
        let slashed = pattern.replace('\\', "/");
        let plain = slashed.trim_start_matches("./");
        for path in PATHS {
            let relative = path.strip_prefix("/work/app/");
            let text = if !plain.contains('/') {
                path.rsplit('/').next()
            } else if plain.starts_with('/') || plain.starts_with("c:") {
                Some(*path)
            } else {
                relative
            };
            let covered = text.is_some_and(|text| {
                before(plain, text, false)
                    || plain
                        .strip_suffix("/**")
                        .is_some_and(|folder| before(folder, text, false))
            });
            let target = Target::Path {
                absolute: (*path).to_string(),
                relative: relative.map(str::to_string),
            };
            for action in [RuleAction::Ask, RuleAction::Deny] {
                let rule = older("read_file", pattern, action);
                assert_eq!(
                    evaluate(&[rule], &[], "read_file", &target),
                    covered.then_some(action),
                    "{pattern} on {path}"
                );
            }
        }
    }
}

fn older(tool: &str, pattern: &str, action: RuleAction) -> PermissionRule {
    PermissionRule {
        tool: tool.into(),
        pattern: pattern.into(),
        action,
    }
}

#[test]
fn a_command_word_is_wide_in_a_deny_and_exact_in_an_allow() {
    let line = Target::Command("cat docs/my-notes.txt".into());
    let on = |action| {
        let rule = older("run_command", "cat **/notes.txt", action);
        evaluate(&[rule], &[], "run_command", &line)
    };
    assert_eq!(on(RuleAction::Deny), Some(RuleAction::Deny));
    assert_eq!(on(RuleAction::Ask), Some(RuleAction::Ask));
    assert_eq!(on(RuleAction::Allow), None);
}

#[test]
fn wide_matching_is_the_matcher_of_before_and_covers_all_that_exact_does() {
    let patterns = [
        "**/.env",
        ".env",
        "**/src/**",
        "/work/**/b",
        "**/**/b",
        "a**/b",
        "/work/app/a/**/",
        "**",
        "*",
        "/work/app/a/?/b",
        "***/b",
    ];
    let odd = ["", "b", "ab", "a/b", "ax/b", r"a\b", "a/", "x/y/ab"];
    for pattern in patterns {
        for path in PATHS.iter().chain(&odd) {
            for fold in [false, true] {
                let covered = wide(pattern, path, fold);
                assert_eq!(covered, before(pattern, path, fold), "{pattern} on {path}");
                assert!(
                    covered || !exact(pattern, path, fold),
                    "{pattern} on {path}"
                );
            }
        }
    }
}

#[test]
fn allow_rules_cover_whole_names_only() {
    for pattern in [".env", "**/.env", "//**/.env"] {
        assert!(hit(pattern, "/work/app/a/.env", RuleKind::Allow));
        assert!(!hit(pattern, "/work/app/prod.env", RuleKind::Allow));
        assert!(!hit(pattern, "/work/app/a/prod.env", RuleKind::Allow));
    }
    for pattern in ["*.env", "**/*.env"] {
        assert!(hit(pattern, "/work/app/.env", RuleKind::Allow));
        assert!(hit(pattern, "/work/app/a/prod.env", RuleKind::Allow));
    }
    for pattern in ["src/**", "**/src/**", "src"] {
        assert!(hit(pattern, "/work/app/src/a.rs", RuleKind::Allow));
        assert!(!hit(pattern, "/work/app/my-src/a.rs", RuleKind::Allow));
    }
}

#[test]
fn deny_and_ask_ignore_case_on_windows_and_macos_and_allow_on_windows_only() {
    let folds = cfg!(any(windows, target_os = "macos"));
    let path = "/work/app/Secrets/Key";
    for kind in BLOCKING {
        assert_eq!(hit("secrets/**", path, kind), folds);
    }
    assert_eq!(hit("secrets/**", path, RuleKind::Allow), cfg!(windows));
    let target = Target::Path {
        absolute: path.into(),
        relative: Some("Secrets/Key".into()),
    };
    for action in [RuleAction::Ask, RuleAction::Deny] {
        let rule = older("read_file", "secrets/**", action);
        assert_eq!(
            evaluate(&[rule], &[], "read_file", &target),
            folds.then_some(action)
        );
    }
    let allow = older("read_file", "secrets/**", RuleAction::Allow);
    assert_eq!(
        evaluate(&[allow], &[], "read_file", &target),
        cfg!(windows).then_some(RuleAction::Allow)
    );
}
