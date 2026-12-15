use super::actions::apply_hunk;
use super::commit::IndexSnapshot;
use super::diff::hunks;
use super::diff::to_wire;
use super::pull_request::Shell;
use super::pull_request::gh_command;
use super::pull_request::push_args;
use super::pull_request::quoted;
use super::pull_request::shown_commands;
use super::*;

#[test]
fn hunks_number_like_unified_diffs_and_apply_both_ways() {
    let old = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n";
    let new = "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\nk\n";
    let found = hunks(old, new);
    assert_eq!(found.len(), 2, "far-apart changes are separate hunks");
    let first = to_wire("x", &found[0]);
    assert_eq!(first.header, "@@ -1,5 +1,5 @@");
    assert!(first.lines.contains(&"-b".to_string()));
    assert!(first.lines.contains(&"+B".to_string()));
    let second = to_wire("x", &found[1]);
    assert_eq!(second.header, "@@ -8,3 +8,4 @@");
    // Rejecting the second hunk reverts only it; accepting the first moves only it.
    let reverted = apply_hunk("x", old, new, &second.id, ReviewAction::Reject).unwrap();
    assert_eq!(reverted, "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\n");
    let accepted = apply_hunk("x", old, new, &first.id, ReviewAction::Accept).unwrap();
    assert_eq!(accepted, "a\nB\nc\nd\ne\nf\ng\nh\ni\nj\n");
    assert!(apply_hunk("x", old, new, "stale", ReviewAction::Accept).is_err());
}

#[test]
fn hunks_follow_the_diffs_own_lines_with_lone_carriage_returns() {
    // The diff splits at a lone `\r` too; the applied ranges must use the same lines.
    let old = "a\rb\nc\nd\ne\nf\ng\nh\ni\nj\nk\n";
    let new = "a\rB\nc\nd\ne\nf\ng\nh\ni\nj\nK\n";
    let found: Vec<ReviewHunk> = hunks(old, new).iter().map(|h| to_wire("x", h)).collect();
    assert_eq!(found.len(), 2);
    assert!(found[0].lines.contains(&"-b".to_string()));
    assert!(
        found[0].lines.contains(&" a".to_string()),
        "no stray \\r in the text"
    );
    let reverted = apply_hunk("x", old, new, &found[1].id, ReviewAction::Reject).unwrap();
    assert_eq!(reverted, "a\rB\nc\nd\ne\nf\ng\nh\ni\nj\nk\n");
    let accepted = apply_hunk("x", old, new, &found[0].id, ReviewAction::Accept).unwrap();
    assert_eq!(accepted, "a\rB\nc\nd\ne\nf\ng\nh\ni\nj\nk\n");
}

fn git_in(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.email=t@example.com", "-c", "user.name=t"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}");
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

#[test]
fn the_auto_fix_push_refuses_transport_settings_that_intercept_it() {
    // A local proxy with certificate checks off would intercept the push, and the
    // credential helper would send the GitHub token through it.
    for (key, value) in [
        ("http.sslVerify", "false"),
        ("http.proxy", "http://127.0.0.1:9"),
        ("http.sslCAInfo", "ca.pem"),
        ("http.curloptResolve", "github.com:443:127.0.0.1"),
        ("http.extraHeader", "X-A: b"),
        ("http.cookieFile", "cookies"),
        ("http.https://github.com/.sslVerify", "false"),
        ("remote.origin.proxy", "http://127.0.0.1:9"),
    ] {
        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path();
        git_in(dir, &["init", "-q", "-b", "main"]);
        assert!(
            check_repository_config(dir, Step::AutofixPush, "push it yourself").is_ok(),
            "a clean repository passes"
        );
        git_in(dir, &["config", "--local", key, value]);
        let refused = check_repository_config(dir, Step::AutofixPush, "push it yourself");
        assert!(refused.is_err(), "{key} is refused");
        assert!(
            check_repository_config(dir, Step::Push, "push it yourself").is_err(),
            "{key} is refused for a push too"
        );
    }
}

#[test]
fn restoring_the_index_puts_the_saved_bytes_back_through_a_sibling_file() {
    let repo = tempfile::tempdir().unwrap();
    let dir = repo.path();
    git_in(dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    git_in(dir, &["add", "a.txt"]);
    git_in(dir, &["commit", "-q", "-m", "init"]);
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    let staged = git_in(dir, &["ls-files", "--stage"]);
    let snapshot = IndexSnapshot::take(dir);
    git_in(dir, &["add", "b.txt"]);
    assert_ne!(git_in(dir, &["ls-files", "--stage"]), staged);
    snapshot.restore().unwrap();
    assert_eq!(git_in(dir, &["ls-files", "--stage"]), staged);
    assert!(
        !dir.join(".git").join("index.imperium-restore").exists(),
        "the sibling file was renamed over the index"
    );
}

#[test]
fn restoring_an_index_that_did_not_exist_removes_it() {
    // An unborn branch with nothing staged has no index file at all.
    let repo = tempfile::tempdir().unwrap();
    let dir = repo.path();
    git_in(dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    let index = dir.join(".git").join("index");
    assert!(!index.exists());
    let snapshot = IndexSnapshot::take(dir);
    git_in(dir, &["add", "a.txt"]);
    assert!(index.exists());
    snapshot.restore().unwrap();
    assert!(!index.exists(), "the index git made is removed");
    assert!(git_in(dir, &["status", "--porcelain"]).contains("?? a.txt"));
}

#[test]
fn a_restore_that_fails_says_why_instead_of_hiding_it() {
    let repo = tempfile::tempdir().unwrap();
    // The "index" is a non-empty folder, which cannot be renamed over or removed as a file.
    let index = repo.path().join("index");
    std::fs::create_dir_all(index.join("inside")).unwrap();
    let with_bytes = IndexSnapshot {
        path: Some(index.clone()),
        bytes: Some(b"saved".to_vec()),
    };
    let note = with_bytes.restore().unwrap_err();
    assert!(note.contains("index"), "{note}");
    assert!(
        !repo.path().join("index.imperium-restore").exists(),
        "the temporary file is cleaned up"
    );
    let without = IndexSnapshot {
        path: Some(index),
        bytes: None,
    };
    assert!(without.restore().is_err());
}

#[test]
fn accepting_keeps_the_working_mode_and_rejecting_restores_the_base() {
    let base = Entry {
        mode: "100644".into(),
        sha: "a".into(),
    };
    let working = Entry {
        mode: "100755".into(),
        sha: "b".into(),
    };
    let accept = result_mode(ReviewAction::Accept, Some(&base), Some(&working));
    let reject = result_mode(ReviewAction::Reject, Some(&base), Some(&working));
    assert_eq!((accept.as_str(), reject.as_str()), ("100755", "100644"));
    assert_eq!(
        result_mode(ReviewAction::Reject, None, Some(&working)),
        "100755"
    );
    // A mode change alone changes the file's id, so a stale whole-file action misses.
    assert_ne!(
        file_id("x", Some(&base), Some(&working)),
        file_id("x", Some(&base), Some(&base))
    );
}

#[test]
fn gh_runs_without_the_repositorys_hooks_or_fsmonitor() {
    let gh = gh_command(
        Path::new("gh"),
        Path::new("."),
        "feat/x",
        "Title",
        Some("main"),
        Path::new("/empty"),
    );
    let envs: std::collections::HashMap<String, Option<String>> = gh
        .get_envs()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.map(|v| v.to_string_lossy().into_owned()),
            )
        })
        .collect();
    let get = |key: &str| envs.get(key).cloned().flatten();
    assert_eq!(get("GIT_CONFIG_COUNT").as_deref(), Some("5"));
    assert_eq!(
        get("GIT_CONFIG_KEY_2").as_deref(),
        Some("submodule.recurse")
    );
    assert_eq!(get("GIT_CONFIG_VALUE_2").as_deref(), Some("false"));
    assert_eq!(
        get("GIT_CONFIG_KEY_3").as_deref(),
        Some("diff.ignoreSubmodules")
    );
    assert_eq!(get("GIT_CONFIG_VALUE_3").as_deref(), Some("all"));
    assert_eq!(
        get("GIT_CONFIG_KEY_4").as_deref(),
        Some("push.recurseSubmodules")
    );
    assert_eq!(get("GIT_CONFIG_VALUE_4").as_deref(), Some("no"));
    assert_eq!(get("GIT_CONFIG_KEY_0").as_deref(), Some("core.fsmonitor"));
    assert_eq!(get("GIT_CONFIG_VALUE_0").as_deref(), Some("false"));
    assert_eq!(get("GIT_CONFIG_KEY_1").as_deref(), Some("core.hooksPath"));
    assert_eq!(get("GIT_CONFIG_VALUE_1").as_deref(), Some("/empty"));
    assert_eq!(
        envs.get("GIT_DIR"),
        Some(&None),
        "git's own variables are dropped"
    );
    let args: Vec<String> = gh
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        args,
        [
            "pr",
            "create",
            "--head",
            "feat/x",
            "--title",
            "Title",
            "--body-file",
            "-",
            "--base",
            "main"
        ]
    );
}

#[test]
fn messages_use_the_title_or_the_files() {
    let paths = vec!["src/a.rs".to_string(), "b.md".to_string()];
    assert!(
        suggested_message("Fix the parser", &paths).starts_with("Fix the parser\n\n- src/a.rs")
    );
    assert!(suggested_message("", &paths).starts_with("Update a.rs, b.md\n"));
    assert_eq!(suggested_message("x", &[]), "");
}

#[test]
fn shown_commands_quote_what_needs_it() {
    use Shell::{Posix, PowerShell};
    assert_eq!(quoted("feat/x", Posix), "feat/x");
    assert_eq!(quoted("feat/x", PowerShell), "feat/x");
    assert_eq!(
        quoted("Add \"x\" $(rm -rf ~)", Posix),
        "'Add \"x\" $(rm -rf ~)'"
    );
    assert_eq!(quoted("it's", Posix), r"'it'\''s'");
    // A leading `@` is splatting in PowerShell, so it is quoted there only.
    assert_eq!(quoted("@args", PowerShell), "'@args'");
    assert_eq!(quoted("@args", Posix), "@args");
    assert_eq!(quoted("a@b", PowerShell), "a@b");
    // A title that would end the quotes and run a command, in each shell.
    let title = "x'; calc; 'y";
    assert_eq!(quoted(title, Posix), r"'x'\''; calc; '\''y'");
    assert_eq!(quoted(title, PowerShell), "'x''; calc; ''y'");
    assert_eq!(
        quoted("a\u{2019}b $env:X", PowerShell),
        "'a\u{2019}\u{2019}b $env:X'"
    );
    // The body is never on the command line, only the file it is in.
    for shell in [Posix, PowerShell] {
        let shown = shown_commands(shell, "main", title, Path::new("/b/body.md"), None);
        assert!(!shown.contains("--body "), "{shown}");
        assert!(shown.contains("--body-file /b/body.md"), "{shown}");
        assert!(shown.contains(&quoted(title, shell)), "{shown}");
        assert!(
            shown.starts_with("git push --recurse-submodules=no -u origin -- refs/heads/main\n")
        );
    }
}

#[test]
fn pushes_never_enter_submodules() {
    let args = push_args("refs/heads/main");
    assert!(args.contains(&"--recurse-submodules=no"));
    let at = args.iter().position(|arg| *arg == "--").unwrap();
    assert_eq!(&args[at..], ["--", "origin", "refs/heads/main"]);
}

/// similar 3 changed its default Myers to take non-minimal shortcuts when two big blocks share
/// little, which moved hunk boundaries and so every hunk id. The diff is pinned to the minimal
/// script: the shared block stays out of both hunks.
#[test]
fn hunks_keep_the_minimal_script_across_a_sparse_shared_block() {
    let side = |tag: &str| {
        let mut text = String::new();
        for i in 0..100 {
            text.push_str(&format!(
                "{tag} first {i}
"
            ));
        }
        text.push_str(
            &"shared line
"
            .repeat(20),
        );
        for i in 0..100 {
            text.push_str(&format!(
                "{tag} last {i}
"
            ));
        }
        text
    };
    let found = hunks(&side("old"), &side("new"));
    let ranges: Vec<_> = found
        .iter()
        .map(|hunk| (hunk.old.clone(), hunk.new.clone()))
        .collect();
    assert_eq!(ranges, [(0..103, 0..103), (117..220, 117..220)]);
    let shared = found
        .iter()
        .flat_map(|hunk| &hunk.lines)
        .filter(|line| line.starts_with(" shared line"))
        .count();
    assert_eq!(shared, 6, "only the context lines around the block");
}
