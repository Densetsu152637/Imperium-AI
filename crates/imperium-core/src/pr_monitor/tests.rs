use imperium_github::{Check, MergeSettings};
use imperium_protocol::methods::{PrConflictState, PrMergeMethod, PrReview, PrState, PrStatus};
use serde_json::Value;

use super::auto_merge::refusal;
use super::orphans::parse_orphans;
use super::poll::{backoff, hold_known_mergeability};
use super::status::{
    build, clean, count_checks, github_method, method, method_name, pr_url, short,
};
use super::*;

fn saved(repo: &str, number: u64) -> Value {
    serde_json::json!({ "repo": repo, "number": number, "head": "abc" })
}

#[test]
fn malformed_turn_off_entries_are_skipped() {
    let list = parse_orphans(vec![
        saved("owner/repo", 1),
        saved("owner/repo", 0),
        saved("not a repo", 2),
        saved("owner/repo/extra", 3),
        saved("/repo", 4),
        saved("owner/", 5),
        serde_json::json!({ "repo": "owner/repo", "number": 6 }),
        serde_json::json!("junk"),
        saved("Own-er_1/re.po", 7),
    ]);
    let kept: Vec<u64> = list.iter().map(|orphan| orphan.number).collect();
    assert_eq!(kept, vec![1, 7]);
}

#[test]
fn the_turn_off_list_keeps_the_newest_hundred() {
    let entries: Vec<Value> = (1..=105).map(|n| saved("owner/repo", n)).collect();
    let list = parse_orphans(entries);
    assert_eq!(list.len(), MAX_ORPHANS);
    assert_eq!(list.first().map(|orphan| orphan.number), Some(6));
    assert_eq!(list.last().map(|orphan| orphan.number), Some(105));
}

#[test]
fn disowning_past_the_cap_drops_the_oldest_and_saves_the_rest() {
    let config = "[models]
default = \"fake:m\"
[endpoints.fake]
base_url = \"http://127.0.0.1:9/v1\"
[workflow]
enabled = false
";
    let settings = imperium_config::Config::from_layers([
        imperium_config::Layer::defaults(),
        imperium_config::Layer::new(
            imperium_config::Source::User("test".into()),
            config.parse().unwrap(),
        ),
    ])
    .settings()
    .unwrap();
    let home = tempfile::tempdir().unwrap();
    let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
    let monitor = state.pr_monitor();
    for number in 1..=(MAX_ORPHANS as u64 + 5) {
        monitor.disown(
            &state,
            Orphan {
                repo: "owner/repo".into(),
                number,
                head: "abc".into(),
            },
        );
    }
    let numbers: Vec<u64> = monitor
        .orphans(&state)
        .list
        .iter()
        .map(|retry| retry.orphan.number)
        .collect();
    assert_eq!(numbers.len(), MAX_ORPHANS);
    assert_eq!(numbers.first(), Some(&6));
    assert_eq!(numbers.last(), Some(&(MAX_ORPHANS as u64 + 5)));
    let saved: Vec<Value> = serde_json::from_str(
        &std::fs::read_to_string(state.data_dir().join(ORPHANS_FILE)).unwrap(),
    )
    .unwrap();
    assert_eq!(saved.len(), MAX_ORPHANS);
    assert_eq!(saved[0]["number"], 6);
}

#[tokio::test]
async fn a_rewound_fork_of_a_bound_session_is_not_bound() {
    let config = "[models]
default = \"fake:m\"
[endpoints.fake]
base_url = \"http://127.0.0.1:9/v1\"
[workflow]
enabled = false
";
    let settings = imperium_config::Config::from_layers([
        imperium_config::Layer::defaults(),
        imperium_config::Layer::new(
            imperium_config::Source::User("test".into()),
            config.parse().unwrap(),
        ),
    ])
    .settings()
    .unwrap();
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    for args in [
        vec!["init", "-q"],
        vec![
            "remote",
            "add",
            "origin",
            "https://github.com/owner/repo.git",
        ],
    ] {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(folder.path())
            .args(args)
            .status()
            .unwrap();
        assert!(status.success());
    }
    let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
    let (session, _) = state
        .create_session(&folder.path().display().to_string(), None)
        .unwrap();
    state.watch(&session, Some(("owner/repo".into(), 7)));
    let meta = |id: &str| -> Value {
        let path = imperium_config::Paths::under(home.path())
            .data_dir()
            .join("sessions")
            .join(format!("{id}.meta.json"));
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    };
    assert_eq!(
        meta(session.id())["pull_request"]["url"],
        "https://github.com/owner/repo/pull/7"
    );
    let fork = state.fork_session(session.id(), 0, None).unwrap();
    assert!(meta(&fork).get("pull_request").is_none());
    let running = state.session(&fork).expect("the fork runs");
    assert!(state.summary(&running).pull_request_url.is_none());
    assert!(state.pr_monitor().url_of(session.id()).is_some());
}

fn read_of(head: &str, base: &str, mergeable: &str) -> PrStatus {
    let pr = imperium_github::PrStatus {
        node_id: "n".into(),
        number: 7,
        title: "t".into(),
        url: String::new(),
        state: "OPEN".into(),
        is_draft: false,
        head_ref: "feature".into(),
        head_sha: head.into(),
        base_ref: base.into(),
        is_in_merge_queue: false,
        review_decision: None,
        mergeable: mergeable.into(),
        merge_state: if mergeable == "UNKNOWN" {
            "UNKNOWN".into()
        } else {
            "DIRTY".into()
        },
        auto_merge: None,
        checks: Vec::new(),
    };
    build("o/r", 7, &pr, None, false)
}

#[test]
fn an_unknown_mergeability_keeps_what_the_card_knew_for_a_short_while() {
    let known = read_of("abc", "main", "CONFLICTING");
    assert_eq!(known.mergeable, PrConflictState::Conflicting);
    let mut held = 0;
    // Two unknown reads in a row keep "conflicting" (and its merge state) ...
    for _ in 0..2 {
        let mut fresh = read_of("abc", "main", "UNKNOWN");
        hold_known_mergeability(Some(&known), &mut fresh, &mut held);
        assert_eq!(fresh.mergeable, PrConflictState::Conflicting);
        assert_eq!(fresh.merge_state, known.merge_state);
    }
    // ... the third says unknown, so a state GitHub never settles on is not shown forever.
    let mut fresh = read_of("abc", "main", "UNKNOWN");
    hold_known_mergeability(Some(&known), &mut fresh, &mut held);
    assert_eq!(fresh.mergeable, PrConflictState::Unknown);
    // A known answer starts the count again.
    let mut fresh = read_of("abc", "main", "MERGEABLE");
    hold_known_mergeability(Some(&known), &mut fresh, &mut held);
    assert_eq!((fresh.mergeable, held), (PrConflictState::Mergeable, 0));
    // A new head or another base shows unknown at once: the old answer was about another
    // commit. Nothing known before shows unknown too.
    for (head, base) in [("def", "main"), ("abc", "next")] {
        let mut fresh = read_of(head, base, "UNKNOWN");
        hold_known_mergeability(Some(&known), &mut fresh, &mut held);
        assert_eq!(fresh.mergeable, PrConflictState::Unknown, "{head} {base}");
    }
    let mut fresh = read_of("abc", "main", "UNKNOWN");
    hold_known_mergeability(None, &mut fresh, &mut held);
    assert_eq!(fresh.mergeable, PrConflictState::Unknown);
}

#[test]
fn settings_a_token_cannot_read_disable_auto_merge_and_are_not_read_as_all_off() {
    let pr = imperium_github::PrStatus {
        node_id: "n".into(),
        number: 7,
        title: "t".into(),
        url: String::new(),
        state: "OPEN".into(),
        is_draft: false,
        head_ref: "feature".into(),
        head_sha: "abc".into(),
        base_ref: "main".into(),
        is_in_merge_queue: false,
        review_decision: None,
        mergeable: "MERGEABLE".into(),
        merge_state: "BLOCKED".into(),
        auto_merge: None,
        checks: Vec::new(),
    };
    // A token without push access gets no `allow_*` flags: the switch says so.
    let unreadable: Result<MergeSettings, String> = Err("no allow_squash_merge".into());
    let status = build("o/r", 7, &pr, Some(&unreadable), false);
    assert!(status.allowed_methods.is_empty());
    assert!(!status.auto_merge.enabled);
    assert_eq!(
        status.auto_merge.reason_unavailable.as_deref(),
        Some("this token cannot read the repository's merge settings")
    );
    // Readable settings list what is allowed, and a repository without auto-merge says so.
    let allowed = MergeSettings {
        squash: true,
        merge: false,
        rebase: true,
        auto_merge: true,
    };
    let readable: Result<MergeSettings, String> = Ok(allowed);
    let status = build("o/r", 7, &pr, Some(&readable), false);
    assert_eq!(
        status.allowed_methods,
        [PrMergeMethod::Squash, PrMergeMethod::Rebase]
    );
    assert_eq!(status.auto_merge.reason_unavailable, None);
    let forbidden: Result<MergeSettings, String> = Ok(MergeSettings {
        auto_merge: false,
        ..allowed
    });
    let status = build("o/r", 7, &pr, Some(&forbidden), false);
    assert_eq!(
        status.auto_merge.reason_unavailable.as_deref(),
        Some("the repository does not allow auto-merge")
    );
}

#[tokio::test]
async fn a_push_for_a_bound_branch_is_refused_when_github_is_not_available() {
    let config = "[models]
default = \"fake:m\"
[endpoints.fake]
base_url = \"http://127.0.0.1:9/v1\"
[workflow]
enabled = false
";
    let settings = imperium_config::Config::from_layers([
        imperium_config::Layer::defaults(),
        imperium_config::Layer::new(
            imperium_config::Source::User("test".into()),
            config.parse().unwrap(),
        ),
    ])
    .settings()
    .unwrap();
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
    let (session, _) = state
        .create_session(&folder.path().display().to_string(), None)
        .unwrap();
    let monitor = state.pr_monitor();
    // Not bound: nothing to turn off, so the push is not held up.
    monitor
        .disable_before_branch_push(&state, session.id(), "feature")
        .await
        .unwrap();
    // Bound, and the daemon has no GitHub to ask: the push is refused.
    state.watch(&session, Some(("owner/repo".into(), 7)));
    let refused = monitor
        .disable_before_branch_push(&state, session.id(), "feature")
        .await
        .unwrap_err();
    assert!(refused.contains("nothing was pushed"), "{refused}");
}

#[test]
fn pull_request_urls_are_read_strictly() {
    let ok = |url: &str| parse_pr_url(url).unwrap();
    assert_eq!(ok("https://github.com/o/r/pull/12"), ("o/r".into(), 12));
    assert_eq!(
        ok("https://github.com/o/r/pull/12/files#x"),
        ("o/r".into(), 12)
    );
    assert_eq!(
        ok(" https://github.com/o/r.x/pull/3/?a=b "),
        ("o/r.x".into(), 3)
    );
    for bad in [
        "http://github.com/o/r/pull/1",
        "https://github.com.evil.com/o/r/pull/1",
        "https://github.com/o/r/issues/1",
        "https://github.com/o/r/pull/0",
        "https://github.com/o/r/pull/x",
        "https://github.com/o/r/pull/1/../../x",
        "https://github.com/o%2f/r/pull/1",
        "https://github.com//r/pull/1",
        "o/r#1",
    ] {
        assert!(parse_pr_url(bad).is_err(), "{bad}");
    }
}

#[test]
fn github_text_loses_control_and_invisible_characters() {
    let message = "GitHub returned 500: \u{202E}gnp.exe\u{2066}\n\u{E0041}\u{AD}x\u{2029}y";
    assert_eq!(
        clean(message, ERROR_CHARS),
        "GitHub returned 500: gnp.exexy"
    );
    assert_eq!(clean(&"a".repeat(500), ERROR_CHARS).len(), ERROR_CHARS);
}

#[test]
fn remotes_name_a_github_repository() {
    for (remote, repo) in [
        ("https://github.com/o/r.git", Some("o/r")),
        ("https://user@github.com/o/r", Some("o/r")),
        ("git@github.com:o/r.git", Some("o/r")),
        ("ssh://git@github.com/o/r.git", Some("o/r")),
        ("git@gitlab.com:o/r.git", None),
        ("https://github.com.evil.com/o/r", None),
        ("/some/folder", None),
        ("https://evil.com?@github.com/o/r.git", None),
        ("https://evil.com#@github.com/o/r.git", None),
        ("https://evil.com\\@github.com/o/r.git", None),
        ("https://github.com/o/r.git?x=1", None),
        ("evil/x@github.com:o/r.git", None),
    ] {
        assert_eq!(github_repo(remote).as_deref(), repo, "{remote}");
    }
}

#[test]
fn failed_polls_back_off_and_respect_a_rate_limit() {
    let interval = Duration::from_secs(60);
    assert_eq!(
        backoff(1, interval, "GitHub returned 502"),
        Duration::from_secs(120)
    );
    assert_eq!(backoff(3, interval, "x"), Duration::from_secs(480));
    assert_eq!(backoff(30, interval, "x"), MAX_BACKOFF);
    let limited = "GitHub rate limit: the next call is allowed in 601s";
    assert_eq!(backoff(1, interval, limited), Duration::from_secs(601));
    assert_eq!(
        backoff(1, interval, "the next call is allowed in 99999s"),
        MAX_BACKOFF
    );
}

#[test]
fn checks_are_counted_and_names_are_cleaned() {
    let check = |name: &str, status: &str, conclusion: Option<&str>| Check {
        name: name.into(),
        status: status.into(),
        conclusion: conclusion.map(str::to_string),
        details_url: String::new(),
    };
    let counts = count_checks(&[
        check("a", "COMPLETED", Some("SUCCESS")),
        check("b\u{202e}\nevil", "COMPLETED", Some("FAILURE")),
        check("c", "IN_PROGRESS", None),
        check("d", "COMPLETED", Some("CANCELLED")),
    ]);
    assert_eq!((counts.passed, counts.failed, counts.pending), (1, 2, 1));
    assert_eq!(counts.failing_names, ["bevil", "d"]);
}

fn open_pr() -> imperium_github::PrStatus {
    imperium_github::PrStatus {
        node_id: "n".into(),
        number: 7,
        title: "t\u{202e}itle".into(),
        url: "https://evil.example/".into(),
        state: "OPEN".into(),
        is_draft: false,
        head_ref: "feature".into(),
        head_sha: "0123456789abcdef".into(),
        base_ref: "main".into(),
        is_in_merge_queue: false,
        review_decision: Some("APPROVED".into()),
        mergeable: "MERGEABLE".into(),
        merge_state: "CLEAN".into(),
        auto_merge: None,
        checks: Vec::new(),
    }
}

#[test]
fn the_wire_status_is_built_from_what_github_reported() {
    let settings: Result<MergeSettings, String> = Err("no".into());
    let status = build("o/r", 7, &open_pr(), Some(&settings), true);
    assert_eq!(status.url, "https://github.com/o/r/pull/7");
    assert_eq!(status.title, "title");
    assert_eq!(status.state, PrState::Open);
    assert_eq!(status.review, PrReview::Approved);
    assert_eq!(status.mergeable, PrConflictState::Mergeable);
    assert_eq!(status.merge_state, "clean");
    assert!(status.auto_archive_on_close);
    assert!(!status.auto_merge.enabled);
    assert_eq!(
        status.auto_merge.reason_unavailable.as_deref(),
        Some("this token cannot read the repository's merge settings")
    );

    let mut merged = open_pr();
    merged.state = "MERGED".into();
    assert_eq!(
        build("o/r", 7, &merged, None, false)
            .auto_merge
            .reason_unavailable
            .as_deref(),
        Some("the pull request is merged")
    );
    let mut closed = open_pr();
    closed.state = "CLOSED".into();
    assert_eq!(build("o/r", 7, &closed, None, false).state, PrState::Closed);
    let mut draft = open_pr();
    draft.is_draft = true;
    let draft = build("o/r", 7, &draft, None, false);
    assert_eq!(draft.state, PrState::Draft);
    assert_eq!(
        draft.auto_merge.reason_unavailable.as_deref(),
        Some("GitHub refuses auto-merge on a draft; mark it ready for review")
    );
    let mut queued = open_pr();
    queued.is_in_merge_queue = true;
    queued.review_decision = Some("CHANGES_REQUESTED".into());
    queued.mergeable = "CONFLICTING".into();
    let queued = build("o/r", 7, &queued, None, false);
    assert_eq!(queued.merge_state, "queued");
    assert_eq!(queued.review, PrReview::ChangesRequested);
    assert_eq!(queued.mergeable, PrConflictState::Conflicting);
    assert_eq!(
        queued.auto_merge.reason_unavailable.as_deref(),
        Some("this pull request is in the merge queue")
    );
}

#[test]
fn merge_methods_convert_both_ways_and_have_names() {
    for (github, wire, name) in [
        (
            imperium_github::MergeMethod::Squash,
            PrMergeMethod::Squash,
            "squash",
        ),
        (
            imperium_github::MergeMethod::Merge,
            PrMergeMethod::Merge,
            "merge",
        ),
        (
            imperium_github::MergeMethod::Rebase,
            PrMergeMethod::Rebase,
            "rebase",
        ),
    ] {
        assert_eq!(method(github), wire);
        assert_eq!(github_method(wire), github);
        assert_eq!(method_name(wire), name);
    }
}

#[test]
fn small_text_helpers_keep_their_output() {
    assert_eq!(short("0123456789abcdef"), "01234567");
    assert_eq!(short("abc"), "abc");
    assert_eq!(pr_url("o/r", 3), "https://github.com/o/r/pull/3");
    assert_eq!(
        key_of("Owner/Repo", 3),
        Key {
            repo: "owner/repo".into(),
            number: 3
        }
    );
    assert_eq!(
        refusal("Pull request is in clean status"),
        "GitHub will not queue auto-merge on a pull request that can already be merged: merge it yourself"
    );
    assert_eq!(refusal("bad\u{202e}\nthing"), "badthing");
    assert_eq!(authority_end("github.com/o/r"), 10);
    assert_eq!(authority_end("evil.com?@github.com/o/r"), 8);
    assert_eq!(authority_end("github.com"), 10);
}
