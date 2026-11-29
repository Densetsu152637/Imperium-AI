//! A workspace without host processes (an evaluation session's, docs/plans/headless-sandbox.md
//! stage 1) starts no process on this machine: commands, background commands and a remote
//! runtime's client are refused before anything is built, in every copy of the workspace. And
//! every place this crate starts a process is listed here, so a new one cannot be added without
//! saying how it keeps to that.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_tools::runtime::RunFuture;
use imperium_tools::{
    Invocation, NO_HOST_PROCESSES_REASON, ProcessSpec, Remote, RunOutput, Runner, ToolError,
    Workspace, no_host_processes_message,
};

/// What starts a process, as it is written in this crate's source.
const SPAWN_CALLS: [&str; 4] = ["Command::new(", ".spawn()", ".status()", ".output()"];

/// Every place outside tests that starts a process (or builds one to start): the file, the call,
/// how often it appears there, and how it keeps to a workspace without host processes. A change
/// to this list is a change to what may run on the host: add the check (or the reason it needs
/// none) before adding the line.
const SPAWN_POINTS: &[(&str, &str, usize, &str)] = &[
    (
        "exec.rs",
        "Command::new(",
        2,
        "shell(): builds `cmd /C` or `sh -c` for a tier or a daemon helper; tool calls reach it \
         only through Sandbox::workspace_command, which checks the flag",
    ),
    (
        "exec.rs",
        ".spawn()",
        1,
        "run_command: checks the flag first, and builds through Sandbox::workspace_command",
    ),
    (
        "processes.rs",
        "Command::new(",
        1,
        "quietly(): taskkill, kill or docker rm, which only stop a background command that \
         already started",
    ),
    ("processes.rs", ".status()", 1, "quietly(), as above"),
    (
        "processes.rs",
        ".spawn()",
        1,
        "Processes::start: checks the flag first, and builds through Sandbox::workspace_command",
    ),
    (
        "runtime.rs",
        "Command::new(",
        1,
        "ProcessRunner, a remote runtime's client: reached only through remote_files, whose \
         remote() checks the flag before the runner is asked",
    ),
    ("runtime.rs", ".spawn()", 1, "ProcessRunner, as above"),
    (
        "sandbox.rs",
        "Command::new(",
        3,
        "the container, bubblewrap and Seatbelt builders of a tier: tool calls reach them only \
         through Sandbox::workspace_command, which checks the flag",
    ),
];

/// `text` without its test module and its comment lines.
fn production_code(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let code = match text.find("\n#[cfg(test)]\nmod tests") {
        Some(at) => &text[..at],
        None => text.as_str(),
    };
    code.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn source_files(dir: &Path, found: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            source_files(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let name = path
                .strip_prefix(Path::new(env!("CARGO_MANIFEST_DIR")).join("src"))
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            found.push((name, std::fs::read_to_string(&path).unwrap()));
        }
    }
}

#[test]
fn every_spawn_point_is_listed_with_how_it_keeps_off_the_host() {
    let mut files = Vec::new();
    source_files(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    assert!(files.len() > 5, "the crate's source was not found");
    let mut found: Vec<(String, &str, usize)> = Vec::new();
    for (name, text) in &files {
        let code = production_code(text);
        for call in SPAWN_CALLS {
            let count = code.matches(call).count();
            if count > 0 {
                found.push((name.clone(), call, count));
            }
        }
    }
    found.sort();
    let mut listed: Vec<(String, &str, usize)> = SPAWN_POINTS
        .iter()
        .map(|(file, call, count, _)| ((*file).to_string(), *call, *count))
        .collect();
    listed.sort();
    assert_eq!(
        found, listed,
        "a place that starts a process was added, moved or removed: make it refuse a workspace \
         without host processes (Workspace::check_host_processes) and update SPAWN_POINTS"
    );
}

/// Records every process it is asked to run.
#[derive(Debug, Default)]
struct Fake {
    calls: Mutex<Vec<ProcessSpec>>,
}

impl Runner for Fake {
    fn run<'a>(
        &'a self,
        spec: &'a ProcessSpec,
        _stdin: Option<&'a [u8]>,
        _timeout: Duration,
    ) -> RunFuture<'a> {
        self.calls.lock().unwrap().push(spec.clone());
        Box::pin(async move {
            Ok(RunOutput {
                code: Some(0),
                stdout: Vec::new(),
                stderr: Vec::new(),
            })
        })
    }
}

async fn call(workspace: &Workspace, name: &str, arguments: &str) -> Result<String, ToolError> {
    Invocation::parse(name, arguments)
        .unwrap()
        .execute(workspace)
        .await
}

fn assert_refused(result: Result<String, ToolError>) {
    match result {
        Err(ToolError::Io(message)) => {
            assert_eq!(message, no_host_processes_message());
            assert!(message.contains(NO_HOST_PROCESSES_REASON), "{message}");
        }
        other => panic!("expected the refusal, got {other:?}"),
    }
}

const WRITE_MARKER: &str = r#"{"command":"echo x > marker"}"#;

#[tokio::test]
async fn a_command_is_refused_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap().without_host_processes();
    assert!(!workspace.host_processes_allowed());
    assert_refused(call(&workspace, "run_command", WRITE_MARKER).await);
    assert!(!dir.path().join("marker").exists());
    // Without the flag the same call runs, so the refusal is the flag's.
    let plain = Workspace::new(dir.path()).unwrap();
    assert!(plain.host_processes_allowed());
    call(&plain, "run_command", WRITE_MARKER).await.unwrap();
    assert!(dir.path().join("marker").exists());
}

#[tokio::test]
async fn every_tier_refuses_before_its_process_is_built() {
    let dir = tempfile::tempdir().unwrap();
    for sandbox in [
        imperium_tools::Sandbox::Os { network: false },
        imperium_tools::Sandbox::Container {
            runtime: "docker".into(),
            image: "ubuntu:24.04".into(),
            network: false,
        },
    ] {
        let workspace = Workspace::new(dir.path())
            .unwrap()
            .with_sandbox(sandbox)
            .without_host_processes();
        assert_refused(call(&workspace, "run_command", WRITE_MARKER).await);
    }
    assert!(!dir.path().join("marker").exists());
}

#[tokio::test]
async fn a_background_command_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap().without_host_processes();
    assert_refused(
        call(
            &workspace,
            "run_command",
            r#"{"command":"echo x > marker","background":true}"#,
        )
        .await,
    );
    match workspace.processes().start(&workspace, "echo x > marker") {
        Err(ToolError::Io(message)) => assert_eq!(message, no_host_processes_message()),
        other => panic!("expected the refusal, got {other:?}"),
    }
    assert_eq!(workspace.processes().running(), 0);
    assert!(!dir.path().join("marker").exists());
}

#[tokio::test]
async fn every_copy_of_the_workspace_keeps_the_flag() {
    let dir = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap().without_host_processes();
    // A subagent's workspace on other folders, and one for another agent.
    let moved = workspace.with_roots(&[other.path()]).unwrap();
    let owned = workspace.with_owner("t1");
    for copy in [&moved, &owned, &workspace.clone()] {
        assert!(!copy.host_processes_allowed());
        assert_refused(call(copy, "run_command", WRITE_MARKER).await);
    }
    assert!(!other.path().join("marker").exists());
}

#[tokio::test]
async fn a_remote_runtime_is_never_asked_to_start_its_client() {
    let fake = Arc::new(Fake::default());
    let workspace = Workspace::remote(
        Remote::Wsl {
            distro: "Ubuntu".into(),
        },
        &["/home/me/app".into()],
        fake.clone(),
    )
    .unwrap()
    .without_host_processes();
    assert_refused(call(&workspace, "run_command", r#"{"command":"cargo test"}"#).await);
    assert_refused(call(&workspace, "read_file", r#"{"path":"src/main.rs"}"#).await);
    assert_refused(
        call(
            &workspace,
            "write_file",
            r#"{"path":"notes.txt","content":"hi"}"#,
        )
        .await,
    );
    assert!(fake.calls.lock().unwrap().is_empty());
}
