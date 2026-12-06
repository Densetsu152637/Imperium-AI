//! Background commands in a remote runtime: the command runs in the runtime behind a local
//! client, its first line (the runtime's process id for it) is taken and never shown, and
//! stopping it, or the session, is a second call to the runtime that stops its process group.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_tools::runtime::{BoxFuture, RunFuture, SpawnEnd, Spawned, SpawnedChild, sh_quote};
use imperium_tools::{Invocation, ProcessSpec, Remote, RunOutput, Runner, ToolError, Workspace};
use tokio::io::{AsyncWriteExt, DuplexStream};
use tokio::sync::oneshot;

/// A runtime whose commands are in memory: it records every script, hands the test the output
/// end of each started command, and ends them when a stop script runs (unless told to ignore it).
#[derive(Debug, Default)]
struct Fake {
    /// What the probe answers.
    tools: Mutex<String>,
    /// The process each started command's client would be, as the spec it was started with.
    spawned: Mutex<Vec<ProcessSpec>>,
    /// The test's end of each started command's standard output.
    outs: Mutex<Vec<Option<DuplexStream>>>,
    /// Ends each started command's client.
    ends: Mutex<Vec<oneshot::Sender<Option<i32>>>>,
    /// The scripts the blocking (stop) calls ran.
    stops: Mutex<Vec<String>>,
    /// The stop calls fail, as an unreachable runtime's would.
    unreachable: AtomicBool,
    /// The stop calls work, but the commands ignore them and keep running.
    survive: AtomicBool,
}

struct FakeChild {
    end: oneshot::Receiver<Option<i32>>,
}

impl SpawnedChild for FakeChild {
    fn wait(&mut self) -> BoxFuture<'_, SpawnEnd> {
        Box::pin(async move {
            match (&mut self.end).await {
                Ok(code) => SpawnEnd::Exited(code),
                Err(_) => SpawnEnd::Stopped,
            }
        })
    }

    fn kill(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

impl Fake {
    fn with_tools(tools: &str) -> Arc<Self> {
        let fake = Fake::default();
        *fake.tools.lock().unwrap() = tools.to_string();
        Arc::new(fake)
    }

    fn scripts(&self) -> Vec<String> {
        self.spawned
            .lock()
            .unwrap()
            .iter()
            .map(|spec| spec.args.last().unwrap().clone())
            .collect()
    }

    fn stops(&self) -> Vec<String> {
        self.stops.lock().unwrap().clone()
    }

    /// The marker word the `index`th started command was told to print its process id after.
    fn marker(&self, index: usize) -> String {
        let script = self.scripts().remove(index);
        let at = script
            .find("imperium-pid-")
            .expect("the script carries a marker");
        script[at..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect()
    }

    /// Writes `text` as the `index`th command's standard output.
    async fn say(&self, index: usize, text: &str) {
        let taken = self.outs.lock().unwrap()[index].take();
        let mut out = taken.expect("the output is not in use");
        out.write_all(text.as_bytes()).await.unwrap();
        out.flush().await.unwrap();
        self.outs.lock().unwrap()[index] = Some(out);
    }

    /// The `index`th command prints its process id, then `text`.
    async fn print(&self, index: usize, pid: u32, text: &str) {
        let line = format!("{} {pid}\n{text}", self.marker(index));
        self.say(index, &line).await;
    }
}

impl Runner for Fake {
    fn run<'a>(
        &'a self,
        spec: &'a ProcessSpec,
        _stdin: Option<&'a [u8]>,
        _timeout: Duration,
    ) -> RunFuture<'a> {
        let script = spec.args.last().unwrap().clone();
        let stdout = if script.starts_with("for t in rg") {
            self.tools.lock().unwrap().clone().into_bytes()
        } else {
            Vec::new()
        };
        Box::pin(async move {
            Ok(RunOutput {
                code: Some(0),
                stdout,
                stderr: Vec::new(),
            })
        })
    }

    fn spawn(&self, spec: &ProcessSpec) -> Result<Spawned, ToolError> {
        self.spawned.lock().unwrap().push(spec.clone());
        let (theirs, ours) = tokio::io::duplex(64 * 1024);
        let (end, ended) = oneshot::channel();
        self.outs.lock().unwrap().push(Some(ours));
        self.ends.lock().unwrap().push(end);
        Ok(Spawned {
            stdout: Some(Box::new(theirs)),
            stderr: None,
            child: Box::new(FakeChild { end: ended }),
        })
    }

    fn run_blocking(&self, spec: &ProcessSpec, _timeout: Duration) -> Result<RunOutput, ToolError> {
        if self.unreachable.load(Ordering::SeqCst) {
            return Err(ToolError::Io("no route to host".into()));
        }
        self.stops
            .lock()
            .unwrap()
            .push(spec.args.last().unwrap().clone());
        if !self.survive.load(Ordering::SeqCst) {
            for end in self.ends.lock().unwrap().drain(..) {
                let _ = end.send(Some(143));
            }
        }
        Ok(RunOutput {
            code: Some(0),
            stdout: Vec::new(),
            stderr: Vec::new(),
        })
    }
}

fn docker(fake: &Arc<Fake>) -> Workspace {
    Workspace::remote(
        Remote::Docker {
            container: "web".into(),
        },
        &["/app".into()],
        fake.clone(),
    )
    .unwrap()
}

async fn call(workspace: &Workspace, name: &str, arguments: &str) -> Result<String, ToolError> {
    Invocation::parse(name, arguments)
        .unwrap()
        .execute(workspace)
        .await
}

fn background(command: &str) -> String {
    serde_json::json!({"command": command, "background": true}).to_string()
}

/// Reads command `id`'s whole output until `text` is in it.
async fn wait_for(workspace: &Workspace, id: &str, text: &str) -> String {
    for _ in 0..100 {
        let output = call(
            workspace,
            "command_output",
            &format!(r#"{{"id":"{id}","since":0}}"#),
        )
        .await
        .unwrap();
        if output.contains(text) {
            return output;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{text:?} never appeared in the output of {id}");
}

#[tokio::test]
async fn the_start_script_carries_the_marker_and_setsid_only_when_the_runtime_has_it() {
    let with = Fake::with_tools("has setsid\nhas git\n");
    let workspace = docker(&with);
    let started = call(&workspace, "run_command", &background("echo hi"))
        .await
        .unwrap();
    assert!(
        started.starts_with("started p1 in the background"),
        "{started}"
    );
    let spec = with.spawned.lock().unwrap()[0].clone();
    assert_eq!(
        spec.args[..8],
        ["exec", "-i", "-w", "/app", "--", "web", "sh", "-c"],
        "{spec}"
    );
    let script = spec.args.last().unwrap();
    assert!(script.starts_with("setsid sh -c "), "{script}");
    assert!(script.ends_with(" & wait $!"), "{script}");
    assert!(script.contains("imperium-pid-"), "{script}");
    workspace.processes().stop_all();

    let without = Fake::with_tools("has git\n");
    let workspace = docker(&without);
    // The command is one quoted word, whatever it holds.
    let hostile = "x'; touch /tmp/pwn; echo '$(id)`id`";
    call(&workspace, "run_command", &background(hostile))
        .await
        .unwrap();
    let script = without.scripts().remove(0);
    assert!(!script.contains("setsid"), "{script}");
    assert!(script.starts_with("echo \"imperium-pid-"), "{script}");
    assert!(
        script.ends_with(&format!("exec sh -c {}", sh_quote(hostile))),
        "{script}"
    );
    workspace.processes().stop_all();
}

#[tokio::test]
async fn the_process_id_line_is_taken_and_never_shown() {
    let fake = Fake::with_tools("has setsid\n");
    let workspace = docker(&fake);
    call(&workspace, "run_command", &background("serve"))
        .await
        .unwrap();
    // A banner the runtime's shell printed first stays; the id line does not.
    fake.say(0, "banner\n").await;
    fake.print(0, 4242, "listening\n").await;
    let output = wait_for(&workspace, "p1", "listening").await;
    assert!(output.contains("banner"), "{output}");
    assert!(!output.contains("4242"), "{output}");
    assert!(!output.contains("imperium-pid-"), "{output}");
    assert!(output.contains("running for"), "{output}");

    // Stopping it makes one call to the runtime: TERM to the group, then KILL.
    let stopped = call(&workspace, "command_stop", r#"{"id":"p1"}"#)
        .await
        .unwrap();
    assert!(!stopped.contains("has not ended yet"), "{stopped}");
    assert!(!stopped.contains("could not be reached"), "{stopped}");
    let stops = fake.stops();
    assert_eq!(stops.len(), 1, "{stops:?}");
    let term = stops[0]
        .find("kill -TERM -- -4242")
        .expect("TERM to the group");
    let kill = stops[0].find("kill -KILL -- -4242").expect("then KILL");
    assert!(term < kill, "{}", stops[0]);
    assert!(
        stops[0].contains("kill -TERM 4242"),
        "a lone process too: {}",
        stops[0]
    );
    assert_eq!(workspace.processes().running(), 0);
}

#[tokio::test]
async fn a_command_that_ends_by_itself_is_reported_with_its_exit_code() {
    let fake = Fake::with_tools("");
    let workspace = docker(&fake);
    call(&workspace, "run_command", &background("make"))
        .await
        .unwrap();
    fake.print(0, 7, "built\n").await;
    wait_for(&workspace, "p1", "built").await;
    fake.ends.lock().unwrap().remove(0).send(Some(3)).unwrap();
    let output = wait_for(&workspace, "p1", "exited with code 3").await;
    assert!(output.contains("built"), "{output}");
    assert!(
        fake.stops().is_empty(),
        "nothing to stop: {:?}",
        fake.stops()
    );
}

#[tokio::test]
async fn an_unreachable_runtime_leaves_the_command_and_the_result_says_so() {
    let fake = Fake::with_tools("has setsid\n");
    let workspace = docker(&fake);
    // Stopped before it printed its id: there is nothing to address.
    call(&workspace, "run_command", &background("one"))
        .await
        .unwrap();
    let early = call(&workspace, "command_stop", r#"{"id":"p1"}"#)
        .await
        .unwrap();
    assert!(early.contains("could not be reached"), "{early}");
    assert!(fake.stops().is_empty());

    // The id is known, but the runtime does not answer.
    call(&workspace, "run_command", &background("two"))
        .await
        .unwrap();
    fake.print(1, 99, "up\n").await;
    wait_for(&workspace, "p2", "up").await;
    fake.unreachable.store(true, Ordering::SeqCst);
    let late = call(&workspace, "command_stop", r#"{"id":"p2"}"#)
        .await
        .unwrap();
    assert!(late.contains("could not be reached"), "{late}");
}

#[tokio::test]
async fn remote_entries_count_toward_the_limit_and_a_session_stop_stops_each() {
    let fake = Fake::with_tools("has setsid\n");
    let workspace = docker(&fake);
    let processes = workspace.processes().clone();
    for index in 0..8usize {
        let id = format!("p{}", index + 1);
        let started = call(&workspace, "run_command", &background("sleep 600"))
            .await
            .unwrap();
        assert!(started.contains(&id), "{started}");
        fake.print(index, 1000 + index as u32, "ready\n").await;
        wait_for(&workspace, &id, "ready").await;
    }
    assert_eq!(processes.running(), 8);
    let ninth = call(&workspace, "run_command", &background("sleep 600")).await;
    assert!(
        matches!(&ninth, Err(ToolError::Invalid(message)) if message.contains("already running")),
        "{ninth:?}"
    );
    assert_eq!(fake.scripts().len(), 8, "the ninth started nothing");

    processes.stop_all_and_wait(Duration::from_secs(10)).await;
    // A stop the waiting task started may still be on its way.
    for _ in 0..100 {
        if fake.stops().len() >= 8 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let stops = fake.stops();
    assert_eq!(stops.len(), 8, "{stops:?}");
    for index in 0..8 {
        let group = format!("kill -TERM -- -{}", 1000 + index);
        assert!(
            stops.iter().any(|script| script.contains(&group)),
            "no stop for {group}: {stops:?}"
        );
    }
    assert_eq!(processes.running(), 0);
}

#[cfg(unix)]
mod real {
    use super::*;
    use imperium_tools::ProcessRunner;

    /// A runtime that is this machine: what `ssh` would hand the remote login shell as one
    /// command line is run by a local `sh` instead.
    #[derive(Debug)]
    struct LocalSh;

    fn local(spec: &ProcessSpec) -> ProcessSpec {
        ProcessSpec::new("sh", ["-c", spec.args.last().unwrap().as_str()])
    }

    impl Runner for LocalSh {
        fn run<'a>(
            &'a self,
            spec: &'a ProcessSpec,
            stdin: Option<&'a [u8]>,
            timeout: Duration,
        ) -> RunFuture<'a> {
            Box::pin(async move {
                let spec = local(spec);
                ProcessRunner.run(&spec, stdin, timeout).await
            })
        }

        fn spawn(&self, spec: &ProcessSpec) -> Result<Spawned, ToolError> {
            ProcessRunner.spawn(&local(spec))
        }

        fn run_blocking(
            &self,
            spec: &ProcessSpec,
            timeout: Duration,
        ) -> Result<RunOutput, ToolError> {
            ProcessRunner.run_blocking(&local(spec), timeout)
        }
    }

    const NEEDLE: &str = "sleep 30.7351";

    fn running() -> bool {
        std::process::Command::new("pgrep")
            .args(["-f", NEEDLE])
            .status()
            .is_ok_and(|status| status.success())
    }

    #[tokio::test]
    async fn a_real_background_command_is_stopped_by_killing_its_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::remote(
            Remote::Ssh {
                host: "devbox".into(),
            },
            &[dir.path().to_string_lossy().into_owned()],
            Arc::new(LocalSh),
        )
        .unwrap();
        let started = call(
            &workspace,
            "run_command",
            &background(&format!("echo ready; {NEEDLE}")),
        )
        .await
        .unwrap();
        assert!(started.starts_with("started p1"), "{started}");
        let output = wait_for(&workspace, "p1", "ready").await;
        assert!(!output.contains("imperium-pid-"), "{output}");
        assert!(running(), "the command runs");

        let stopped = call(&workspace, "command_stop", r#"{"id":"p1"}"#)
            .await
            .unwrap();
        assert!(!stopped.contains("has not ended yet"), "{stopped}");
        for _ in 0..50 {
            if !running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(!running(), "pgrep still finds the command after {stopped}");
        assert_eq!(workspace.processes().running(), 0);
    }
}
