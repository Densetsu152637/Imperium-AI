//! `imperium config set` with no daemon to ask writes `config.toml` itself, but never for a
//! command run for one of the daemon's agents. Who ran it is recorded either way, and a caller
//! nobody can tell apart is recorded as unknown.

use std::process::Command;

/// The mark the daemon sets in the environment of every command it runs for an agent.
const SPAWNED_MARK: &str = "IMPERIUM_SPAWNED_BY_DAEMON";

/// The callers the record in `home` names, in order.
fn recorded(home: &std::path::Path) -> Vec<(String, bool)> {
    let file = home.join("data").join("commands-by-caller.jsonl");
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .map(|line| {
            let line: serde_json::Value = serde_json::from_str(line).expect("a line of JSON");
            assert_eq!(line["command"], "changing pets.enabled");
            (
                line["caller"].as_str().expect("a caller").to_owned(),
                line["allowed"].as_bool().expect("an outcome"),
            )
        })
        .collect()
}

fn config_set(home: &std::path::Path, agent: bool) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_imperium"));
    command
        .args(["config", "set", "pets.enabled", "false"])
        .env("IMPERIUM_HOME", home)
        // No daemon is started on demand: the offline path is what is tested.
        .env("IMPERIUM_NO_DAEMON_SPAWN", "1")
        .env_remove(SPAWNED_MARK);
    if agent {
        command.env(SPAWNED_MARK, "1");
    }
    command.output().expect("the imperium binary runs")
}

#[test]
fn an_agent_run_config_set_writes_nothing_without_the_daemon() {
    let home = tempfile::tempdir().unwrap();
    let output = config_set(home.path(), true);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("Nothing was changed"), "{stderr}");
    assert_eq!(recorded(home.path()), [("agent".to_owned(), false)]);
    let config = home.path().join("config").join("config.toml");
    let written = std::fs::read_to_string(&config).unwrap_or_default();
    assert!(!written.contains("pets"), "{written}");
}

#[test]
fn the_users_own_config_set_follows_the_verdict_of_its_tree() {
    use imperium_local::caller::Verdict;
    // The child's tree is this test process's plus the child, so it gets this process's verdict.
    // No tree the test spawns can mend a gap above it (on Windows the chain tops out at an exited
    // launcher, on a desktop and on CI runners alike), so each case is asserted, not skipped:
    // only a caller nobody can tell apart while a daemon runs writes nothing.
    let verdict = imperium_local::caller::verdict();
    if verdict == Verdict::Agent {
        // Run from under one of the daemon's agents, the mark on an ancestor cannot be cleared
        // from a child's environment: the user's case cannot be staged there.
        eprintln!("skipped: this test process runs under an agent");
        return;
    }
    // Unix hands an orphan to PID 1, so an unmarked tree reaches the top here: Unknown would mean
    // the walk refuses every user offline, which the match below must not absorb.
    #[cfg(not(windows))]
    assert_eq!(
        verdict,
        Verdict::User,
        "the walk must reach the top of an unmarked tree here"
    );
    // On Windows Unknown is expected with no daemon running: only a running daemon's agent job can
    // show that a process is not an agent's (`imperium_local::caller`).
    let daemon = imperium_local::caller::daemon_running();
    let home = tempfile::tempdir().unwrap();
    let output = config_set(home.path(), false);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let config = home.path().join("config").join("config.toml");
    let written = std::fs::read_to_string(&config).unwrap_or_default();
    if verdict == Verdict::Unknown && daemon {
        assert!(!output.status.success(), "{stderr}");
        assert!(stderr.contains("cannot tell"), "{stderr}");
        assert!(!written.contains("pets"), "{written}");
        assert_eq!(recorded(home.path()), [("unknown".to_owned(), false)]);
    } else {
        assert!(output.status.success(), "{stderr}");
        assert!(written.contains("pets"), "{written}");
        let caller = if verdict == Verdict::User {
            "user"
        } else {
            "unknown"
        };
        assert_eq!(recorded(home.path()), [(caller.to_owned(), true)]);
    }
}
