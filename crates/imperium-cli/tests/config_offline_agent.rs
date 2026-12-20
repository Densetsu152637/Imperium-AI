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
fn the_users_own_config_set_still_writes_the_file_offline() {
    // Run from under one of the daemon's agents, the binary sees the mark on an ancestor, which
    // no child environment can clear: the user's case cannot be staged there. Only that positive
    // verdict skips; an unreadable tree must fail here, not hide a guard that refuses every user.
    if imperium_local::caller::run_for_an_agent() {
        eprintln!("skipped: this test process runs under an agent");
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let output = config_set(home.path(), false);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let config = home.path().join("config").join("config.toml");
    let written = std::fs::read_to_string(&config).unwrap();
    assert!(written.contains("pets"), "{written}");
}
