//! Windows: every process a daemon starts for an agent is in the daemon's agent job, and a child
//! that asks to break away from its jobs does not leave it.
#![cfg(windows)]

use std::{process::Stdio, time::Duration};

use imperium_limits::{
    Caps, Class, Config, Limits, UnitSpec,
    windows::{in_agent_job, spawn_in_agent_job},
};
use tokio::{
    io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader},
    process::{ChildStdin, ChildStdout, Command},
};

const PROBE: &str = env!("CARGO_BIN_EXE_limit_probe");

fn spec(class: Class) -> UnitSpec {
    UnitSpec {
        class,
        caps: Caps::default(),
        session: Some("s".to_owned()),
        label: "probe".to_owned(),
    }
}

/// Tells the `breakaway` probe to start its `CREATE_BREAKAWAY_FROM_JOB` child, and checks that
/// the child was refused or is in this process's agent job.
async fn assert_no_breakaway(mut stdin: ChildStdin, stdout: ChildStdout) {
    stdin.write_all(b"go\n").await.unwrap();
    stdin.flush().await.unwrap();
    let mut lines = BufReader::new(stdout).lines();
    let line = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
        .await
        .expect("the probe answers")
        .unwrap()
        .expect("the probe prints a line");
    if let Some(pid) = line.strip_prefix("started ") {
        let inside = in_agent_job(std::process::id(), pid.parse().unwrap());
        assert!(inside.unwrap(), "the breakaway child left the agent job");
    } else {
        assert!(line.starts_with("refused "), "{line}");
    }
}

/// Agents' units are in the agent job whatever their class; the user's terminals are not.
#[tokio::test]
async fn agents_units_are_in_the_agent_job_and_terminals_are_not() {
    let limits = Limits::new(Config::default()).unwrap();
    for (class, expected) in [
        (Class::Command, true),
        (Class::Hook, true),
        (Class::Mcp, true),
        (Class::Terminal, false),
    ] {
        let mut command = limits.command(spec(class), PROBE).unwrap();
        command
            .args(["sleep", "30"])
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        let unit = command.spawn().unwrap();
        assert_eq!(
            in_agent_job(std::process::id(), unit.id()).unwrap(),
            expected,
            "{class:?}"
        );
        unit.stop();
    }
}

#[tokio::test]
async fn a_units_child_cannot_break_away_from_the_agent_job() {
    let limits = Limits::new(Config::default()).unwrap();
    let mut command = limits.command(spec(Class::Command), PROBE).unwrap();
    command
        .arg("breakaway")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    let mut unit = command.spawn().unwrap();
    assert_no_breakaway(unit.stdin.take().unwrap(), unit.stdout.take().unwrap()).await;
    unit.stop();
}

/// The same with no unit, where the agent job is the only job of ours the command is in.
#[tokio::test]
async fn an_uncapped_commands_child_cannot_break_away_from_the_agent_job() {
    let mut command = Command::new(PROBE);
    command
        .arg("breakaway")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    let mut child = spawn_in_agent_job(&mut command).unwrap();
    assert_no_breakaway(child.stdin.take().unwrap(), child.stdout.take().unwrap()).await;
}
