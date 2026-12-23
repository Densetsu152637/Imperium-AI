//! `imperium config set` with no daemon to ask writes `config.toml` itself, but never for a
//! command run for one of the daemon's agents: that caller's change is the daemon's to judge.

use std::process::Command;

/// The mark the daemon sets in the environment of every command it runs for an agent.
const SPAWNED_MARK: &str = "IMPERIUM_SPAWNED_BY_DAEMON";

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
    assert!(stderr.contains("not changed"), "{stderr}");
    let config = home.path().join("config").join("config.toml");
    let written = std::fs::read_to_string(&config).unwrap_or_default();
    assert!(!written.contains("pets"), "{written}");
}

#[test]
fn the_users_own_config_set_follows_the_verdict_of_its_tree() {
    use imperium_local::caller::Verdict;
    // The child's tree is this test process's plus the child, so it gets this process's verdict.
    // No tree the test spawns can mend a gap above it (on Windows the chain tops out at an exited
    // launcher, on a desktop and on CI runners alike), so each verdict is asserted, not skipped:
    // a complete tree must write the file, and an unreadable one must refuse with its own message
    // and write nothing, never be taken for the user's.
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
    let home = tempfile::tempdir().unwrap();
    let output = config_set(home.path(), false);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let config = home.path().join("config").join("config.toml");
    let written = std::fs::read_to_string(&config).unwrap_or_default();
    match verdict {
        Verdict::User => {
            assert!(output.status.success(), "{stderr}");
            assert!(written.contains("pets"), "{written}");
        }
        _ => {
            assert!(!output.status.success(), "{stderr}");
            assert!(stderr.contains("cannot tell"), "{stderr}");
            assert!(!written.contains("pets"), "{written}");
        }
    }
}
