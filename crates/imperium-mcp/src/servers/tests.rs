use std::time::Instant;

use serde_json::json;

use super::*;

#[test]
fn imperiums_own_server_is_not_started_from_inside_imperium() {
    let own = |command: &str, args: &[&str]| {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        is_own_bridge(command, &args)
    };
    assert!(own("imperium", &["mcp-serve"]));
    assert!(own(
        "imperium",
        &["--remote", "box", "mcp-serve", "--tools"]
    ));
    assert!(own(
        "C:\\Program Files\\Imperium\\imperium.exe",
        &["mcp-serve"]
    ));
    assert!(own("/usr/local/bin/imperium", &["mcp-serve", "--tools"]));
    assert!(own("cmd", &["/c", "imperium mcp-serve --tools"]));
    assert!(!own("imperium", &["status"]));
    assert!(!own(
        "npx",
        &["-y", "@modelcontextprotocol/server-filesystem"]
    ));
    assert!(!own("other-server", &["mcp-serve"]));
}

#[test]
fn a_server_started_three_times_in_the_window_is_given_up_for_good() {
    let start = Instant::now();
    let mut restarts = Restarts::default();
    for round in 0..RESTARTS {
        assert!(restarts.allow(start + Duration::from_secs(round as u64)));
    }
    assert!(!restarts.allow(start + Duration::from_secs(10)));
    // Long after the window has passed it is still refused: only the session starts it again.
    let later = start + RESTART_WINDOW * 3;
    assert!(!restarts.allow(later));
    assert!(!restarts.allow(later + RESTART_WINDOW));
}

#[test]
fn starts_spread_over_more_than_the_window_are_not_given_up_on() {
    let start = Instant::now();
    let mut restarts = Restarts::default();
    for round in 0..10 {
        let at = start + (RESTART_WINDOW + Duration::from_secs(1)) * round;
        assert!(restarts.allow(at), "round {round}");
    }
}

#[test]
fn names_are_qualified_and_sanitised() {
    assert_eq!(
        qualified_name("github", "create_issue"),
        "mcp__github__create_issue"
    );
    assert_eq!(qualified_name("my server", "a.b"), "mcp__my_server__a_b");
    assert_eq!(qualified_name("s", &"x".repeat(100)).len(), 64);
}

#[test]
fn content_blocks_become_text() {
    let result = json!({"content": [
        {"type": "text", "text": "hello"},
        {"type": "image", "mimeType": "image/png", "data": "..."},
        {"type": "resource", "resource": {"uri": "file:///a", "text": "inline"}},
    ]});
    assert_eq!(content_text(&result), "hello\n[image image/png]\ninline");
    assert_eq!(
        content_text(&json!({"content": [], "structuredContent": {"n": 1}})),
        r#"{"n":1}"#
    );
}
