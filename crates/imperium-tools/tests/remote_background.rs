//! Background commands in a remote runtime: the command runs in the runtime behind a local
//! client, its first line (the runtime's process id for it) is taken and never shown, and
//! stopping it, or the session, is a second call to the runtime that stops its process group. A
//! foreground command is ended the same way when the session's commands are ended for good, or its
//! call is given up.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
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
    /// The stop calls' client exits non-zero without the stop script's last word, as an
    /// unreachable runtime's would.
    unreachable: AtomicBool,
    /// The stop calls work, but the commands ignore them and keep running.
    survive: AtomicBool,
    /// How many times started commands' waiters waited for `finished`.
    finished: Arc<AtomicUsize>,
    /// The foreground scripts that ran; none of them ends by itself unless `ends_at_once`.
    held: Mutex<Vec<String>>,
    ends_at_once: AtomicBool,
    /// How many stop calls began.
    stopping: AtomicUsize,
    /// How long a stop call takes, in milliseconds.
    stop_takes_ms: AtomicU64,
}

struct FakeChild {
    end: oneshot::Receiver<Option<i32>>,
    finished: Arc<AtomicUsize>,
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

    fn finished(&mut self) -> BoxFuture<'_, ()> {
        let finished = Arc::clone(&self.finished);
        Box::pin(async move {
            finished.fetch_add(1, Ordering::SeqCst);
        })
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

    /// The runtime says the `index`th command has ended (its shell's last line).
    async fn end_line(&self, index: usize) {
        let line = format!("{} end\n", self.marker(index));
        self.say(index, &line).await;
    }

    /// The `index`th command's client closes its output.
    fn close(&self, index: usize) {
        self.outs.lock().unwrap()[index] = None;
    }

    /// Waits until a stop call names `needle`.
    async fn wait_for_stop(&self, needle: &str) {
        for _ in 0..100 {
            if self.stops().iter().any(|script| script.contains(needle)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no stop call holds {needle:?}: {:?}", self.stops());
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
        let probe = script.starts_with("for t in rg");
        let stdout = if probe {
            self.tools.lock().unwrap().clone().into_bytes()
        } else {
            self.held.lock().unwrap().push(script);
            Vec::new()
        };
        let ends = probe || self.ends_at_once.load(Ordering::SeqCst);
        Box::pin(async move {
            if !ends {
                std::future::pending::<()>().await;
            }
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
            child: Box::new(FakeChild {
                end: ended,
                finished: Arc::clone(&self.finished),
            }),
        })
    }

    fn run_blocking(&self, spec: &ProcessSpec, _timeout: Duration) -> Result<RunOutput, ToolError> {
        // The stop call runs from `/`, not the workspace folder.
        assert_eq!(spec.args[..4], ["exec", "-i", "-w", "/"], "{spec}");
        let script = spec.args.last().unwrap().clone();
        self.stopping.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(
            self.stop_takes_ms.load(Ordering::SeqCst),
        ));
        if self.unreachable.load(Ordering::SeqCst) {
            // The client ran and failed: no error to start it, only a code and a message.
            return Ok(RunOutput {
                code: Some(255),
                stdout: Vec::new(),
                stderr: b"Error response from daemon: container web is not running".to_vec(),
            });
        }
        self.stops.lock().unwrap().push(script.clone());
        if !self.survive.load(Ordering::SeqCst) {
            for end in self.ends.lock().unwrap().drain(..) {
                let _ = end.send(Some(143));
            }
        }
        // What the script's last `echo` prints, as the runtime would.
        let last = script.rsplit("echo ").next().unwrap_or_default();
        Ok(RunOutput {
            code: Some(0),
            stdout: format!("{last}\n").into_bytes(),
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
    assert_eq!(
        script,
        &Remote::background_script("echo hi", &with.marker(0), true),
        "{script}"
    );
    assert!(script.starts_with("setsid sh -c "), "{script}");
    assert!(
        script.contains(" & wait $!; echo \"imperium-pid-"),
        "{script}"
    );
    assert!(script.ends_with(" end\""), "{script}");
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
    assert!(
        script.starts_with("sh -c 'echo \"imperium-pid-"),
        "{script}"
    );
    let marker = without.marker(0);
    let inner = format!("echo \"{marker} $$\"; exec sh -c {}", sh_quote(hostile));
    assert_eq!(
        script,
        format!(
            "sh -c {} & wait $!; echo \"{marker} end\"",
            sh_quote(&inner)
        )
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

    // Stopping it makes one call to the runtime: TERM to the group, then KILL if it is left.
    let stopped = call(&workspace, "command_stop", r#"{"id":"p1"}"#)
        .await
        .unwrap();
    assert!(!stopped.contains("has not ended yet"), "{stopped}");
    assert!(!stopped.contains("could not be reached"), "{stopped}");
    let stops = fake.stops();
    assert_eq!(stops.len(), 1, "{stops:?}");
    let term = stops[0]
        .find("kill -TERM -4242")
        .expect("TERM to the group");
    let kill = stops[0].find("kill -KILL -4242").expect("then KILL");
    assert!(term < kill, "{}", stops[0]);
    assert!(
        !stops[0].contains("kill -TERM 4242"),
        "the group only, never a lone process by the same number: {}",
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
    // The runtime says it ended, then its client exits with its code.
    fake.end_line(0).await;
    fake.close(0);
    fake.ends.lock().unwrap().remove(0).send(Some(3)).unwrap();
    let output = wait_for(&workspace, "p1", "exited with code 3").await;
    assert!(output.contains("built"), "{output}");
    assert!(
        !output.contains("imperium-pid-"),
        "the end line is never shown: {output}"
    );
    assert!(!output.contains("client ended"), "{output}");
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
    // Stopped before it printed its id: it waits a little for the id, then says so...
    call(&workspace, "run_command", &background("one"))
        .await
        .unwrap();
    let early = call(&workspace, "command_stop", r#"{"id":"p1"}"#)
        .await
        .unwrap();
    assert!(early.contains("could not be reached"), "{early}");
    assert!(fake.stops().is_empty());
    // ...and the stop is remembered: it is made when the id comes after all.
    fake.print(0, 4141, "").await;
    fake.wait_for_stop("kill -TERM -4141").await;

    // The id is known, but the runtime does not answer: its client exits non-zero without the
    // stop script's last word, which is not taken as reaching it.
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
        let group = format!("kill -TERM -{}", 1000 + index);
        assert!(
            stops.iter().any(|script| script.contains(&group)),
            "no stop for {group}: {stops:?}"
        );
    }
    assert_eq!(processes.running(), 0);
}

/// Starts a long foreground command and returns its call once the runtime has it.
async fn in_the_foreground(
    fake: &Fake,
    workspace: &Workspace,
) -> tokio::task::JoinHandle<Result<String, ToolError>> {
    let runs = workspace.clone();
    let running = tokio::spawn(async move {
        let arguments = r#"{"command":"sleep 600","timeout_s":600}"#;
        call(&runs, "run_command", arguments).await
    });
    for _ in 0..100 {
        if !fake.held.lock().unwrap().is_empty() {
            return running;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the command never started");
}

/// The file the only foreground script keeps its command's process id in.
fn pid_file(fake: &Fake) -> String {
    let script = fake.held.lock().unwrap()[0].clone();
    let file = script.split('"').nth(1).unwrap().to_string();
    assert!(file.contains("imperium-pid-"), "{script}");
    file
}

/// Runs a long foreground command until the session's commands are ended for good; returns what
/// the call says.
async fn ended_in_the_foreground(fake: &Arc<Fake>) -> String {
    let workspace = docker(fake);
    let running = in_the_foreground(fake, &workspace).await;
    let processes = workspace.processes().clone();
    tokio::task::spawn_blocking(move || processes.stop_all_now())
        .await
        .unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("the command outlived the stop")
        .unwrap();
    // Nothing starts after it.
    let later = call(&workspace, "run_command", r#"{"command":"ls"}"#).await;
    assert!(matches!(&later, Err(ToolError::Io(_))), "{later:?}");
    assert_eq!(fake.held.lock().unwrap().len(), 1);
    match ended {
        Err(ToolError::Io(message)) => message,
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ending_the_sessions_commands_ends_a_foreground_command_in_the_runtime() {
    let fake = Fake::with_tools("");
    let message = ended_in_the_foreground(&fake).await;
    assert_eq!(message, "stopped: the run ended");
    // One call to the runtime, which finds the command by the file its script made.
    let stops = fake.stops();
    assert_eq!(stops.len(), 1, "{stops:?}");
    let file = pid_file(&fake);
    assert!(stops[0].contains(&file), "{} has not {file}", stops[0]);
}

/// A caller that drops the call ends the command in the runtime too, and ending the session's
/// commands for good right after waits for that.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_foreground_call_that_is_dropped_ends_its_command_in_the_runtime() {
    let fake = Fake::with_tools("");
    fake.stop_takes_ms.store(500, Ordering::SeqCst);
    let workspace = docker(&fake);
    let running = in_the_foreground(&fake, &workspace).await;
    running.abort();
    assert!(running.await.unwrap_err().is_cancelled());

    let processes = workspace.processes().clone();
    tokio::task::spawn_blocking(move || processes.stop_all_now())
        .await
        .unwrap();
    let stops = fake.stops();
    assert_eq!(stops.len(), 1, "{stops:?}");
    let file = pid_file(&fake);
    assert!(stops[0].contains(&file), "{} has not {file}", stops[0]);
}

/// The call is dropped while the halt's own stop call is on its way: that call is still waited
/// for, and no second one is made.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_dropped_during_its_stop_is_still_waited_for() {
    let fake = Fake::with_tools("");
    fake.stop_takes_ms.store(1_000, Ordering::SeqCst);
    let workspace = docker(&fake);
    let running = in_the_foreground(&fake, &workspace).await;
    let processes = workspace.processes().clone();
    let ending = tokio::task::spawn_blocking(move || processes.stop_all_now());
    for _ in 0..500 {
        if fake.stopping.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    running.abort();
    assert!(running.await.unwrap_err().is_cancelled());
    ending.await.unwrap();
    assert_eq!(fake.stops().len(), 1);
    assert_eq!(fake.stopping.load(Ordering::SeqCst), 1);
}

/// A command that ended by itself is not stopped afterwards.
#[tokio::test]
async fn a_foreground_command_that_ended_is_not_stopped() {
    let fake = Fake::with_tools("");
    fake.ends_at_once.store(true, Ordering::SeqCst);
    let workspace = docker(&fake);
    call(&workspace, "run_command", r#"{"command":"ls"}"#)
        .await
        .unwrap();
    let processes = workspace.processes().clone();
    tokio::task::spawn_blocking(move || processes.stop_all_now())
        .await
        .unwrap();
    assert_eq!(fake.stopping.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_foreground_command_that_could_not_be_stopped_there_says_so() {
    let fake = Fake::with_tools("");
    fake.unreachable.store(true, Ordering::SeqCst);
    let message = ended_in_the_foreground(&fake).await;
    assert!(message.contains("may still be running there"), "{message}");
}

#[tokio::test]
async fn a_stop_made_before_the_id_arrives_is_made_when_it_does() {
    let fake = Fake::with_tools("has setsid\n");
    let workspace = docker(&fake);
    call(&workspace, "run_command", &background("slow"))
        .await
        .unwrap();
    let (stopped, ()) = tokio::join!(call(&workspace, "command_stop", r#"{"id":"p1"}"#), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        fake.print(0, 555, "").await;
    });
    let stopped = stopped.unwrap();
    assert!(!stopped.contains("could not be reached"), "{stopped}");
    let stops = fake.stops();
    assert_eq!(stops.len(), 1, "one call, however many asked: {stops:?}");
    assert!(stops[0].contains("kill -TERM -555"), "{stops:?}");
}

#[tokio::test]
async fn a_client_that_ends_before_its_command_has_the_command_stopped_there() {
    let fake = Fake::with_tools("has setsid\n");
    let workspace = docker(&fake);
    call(&workspace, "run_command", &background("serve"))
        .await
        .unwrap();
    fake.print(0, 321, "up\n").await;
    wait_for(&workspace, "p1", "up").await;
    // The connection dropped: the client exits, and the runtime never said the command ended.
    fake.close(0);
    fake.ends.lock().unwrap().remove(0).send(Some(255)).unwrap();
    let output = wait_for(&workspace, "p1", "exited with code 255").await;
    assert!(
        output.contains("its client ended before the command did, so the command was stopped"),
        "{output}"
    );
    let stops = fake.stops();
    assert_eq!(stops.len(), 1, "{stops:?}");
    assert!(stops[0].contains("kill -TERM -321"), "{stops:?}");

    // The runtime cannot be reached either: the result says the command may still run there.
    fake.unreachable.store(true, Ordering::SeqCst);
    call(&workspace, "run_command", &background("serve"))
        .await
        .unwrap();
    fake.print(1, 654, "up\n").await;
    wait_for(&workspace, "p2", "up").await;
    fake.close(1);
    fake.ends.lock().unwrap().remove(0).send(Some(255)).unwrap();
    let output = wait_for(&workspace, "p2", "may still be running there").await;
    assert!(output.contains("exited with code 255"), "{output}");
}

#[tokio::test]
async fn a_stopped_command_s_waiter_runs_to_its_end() {
    // The waiter selects on the stop signal twice; a receiver polled again after it completed
    // panics, which would end the waiter before it waits for what the client left.
    let fake = Fake::with_tools("has setsid\n");
    let workspace = docker(&fake);
    const COMMANDS: usize = 12;
    for index in 0..COMMANDS {
        let id = format!("p{}", index + 1);
        call(&workspace, "run_command", &background("serve"))
            .await
            .unwrap();
        fake.print(index, 2000 + index as u32, "up\n").await;
        wait_for(&workspace, &id, "up").await;
        fake.close(index);
        let stopped = call(&workspace, "command_stop", &format!(r#"{{"id":"{id}"}}"#))
            .await
            .unwrap();
        assert!(stopped.contains("stopped"), "{stopped}");
    }
    // A stopped command's waiter waits for `finished` twice: before it publishes the end (the
    // unit was torn down) and at its end, for what the client left.
    let waits = 2 * COMMANDS;
    for _ in 0..100 {
        if fake.finished.load(Ordering::SeqCst) == waits {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(fake.finished.load(Ordering::SeqCst), waits);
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
        finds(NEEDLE)
    }

    fn finds(command: &str) -> bool {
        std::process::Command::new("pgrep")
            .args(["-f", command])
            .status()
            .is_ok_and(|status| status.success())
    }

    fn here(dir: &tempfile::TempDir) -> Workspace {
        Workspace::remote(
            Remote::Ssh {
                host: "devbox".into(),
            },
            &[dir.path().to_string_lossy().into_owned()],
            Arc::new(LocalSh),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn a_real_foreground_command_keeps_its_output_and_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = here(&dir);
        let arguments = r#"{"command":"pwd; echo oops >&2; exit 7"}"#;
        let output = call(&workspace, "run_command", arguments).await.unwrap();
        assert!(output.starts_with("exit code 7\n"), "{output}");
        let name = dir.path().file_name().unwrap().to_string_lossy();
        assert!(output.contains(&*name), "it runs in the folder: {output}");
        assert!(output.contains("--- stderr ---\noops"), "{output}");
        // The folder is gone: nothing runs anywhere else instead.
        let gone = tempfile::tempdir().unwrap();
        let workspace = here(&gone);
        drop(gone);
        let output = call(&workspace, "run_command", r#"{"command":"echo it-ran"}"#)
            .await
            .unwrap();
        assert!(!output.starts_with("exit code 0"), "{output}");
        assert!(!output.contains("it-ran"), "{output}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_real_foreground_command_is_stopped_with_the_sessions_commands() {
        const LONG: &str = "sleep 30.9127";
        let dir = tempfile::tempdir().unwrap();
        let workspace = here(&dir);
        let runs = workspace.clone();
        let running = tokio::spawn(async move {
            // The file says that the command itself has begun.
            let command = format!("touch begun; exec {LONG}");
            let arguments = serde_json::json!({ "command": command }).to_string();
            call(&runs, "run_command", &arguments).await
        });
        for _ in 0..100 {
            if dir.path().join("begun").exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(finds(LONG), "the command runs");
        let processes = workspace.processes().clone();
        tokio::task::spawn_blocking(move || processes.stop_all_now())
            .await
            .unwrap();
        let ended = running.await.unwrap();
        assert!(
            matches!(&ended, Err(ToolError::Io(message)) if message == "stopped: the run ended"),
            "{ended:?}"
        );
        for _ in 0..50 {
            if !finds(LONG) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(!finds(LONG), "the command outlived the stop");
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
