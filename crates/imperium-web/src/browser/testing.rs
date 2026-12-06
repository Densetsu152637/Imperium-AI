//! Stand-ins for the browser in tests: a pipe whose other end answers like a browser, and the
//! operating system's view of a process tree and its sockets.

pub(crate) use tests::*;

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use serde_json::{Value, json};

    use crate::cdp::Pipe;

    /// What a stand-in browser does with one command.
    pub(crate) enum Reply {
        /// Answers with this result.
        Answer(Value),
        /// Sends this event first, then answers with the result.
        EventThen(Value, Value),
        /// Answers with a protocol error.
        Refuse(&'static str),
        /// Answers with the result, then closes the pipe.
        AnswerThenClose(Value),
        /// Says nothing.
        Silent,
    }

    /// Each command a stand-in was sent, as "method session target-or-url", the session being
    /// `browser` for a browser-level command.
    pub(crate) type Seen = Arc<Mutex<Vec<String>>>;

    /// A pipe whose other end is a stand-in browser: `answer` decides each reply, and with
    /// `chatty` an event is sent every 50 ms as well.
    pub(crate) fn mock_pipe(
        chatty: bool,
        mut answer: impl FnMut(&Value) -> Reply + Send + 'static,
    ) -> (Pipe, Seen) {
        let (pipe, mut remote) = Pipe::pair();
        let seen = Seen::default();
        let noted = Arc::clone(&seen);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(50));
            let send = |value: Value| value.to_string().into_bytes();
            loop {
                tokio::select! {
                    command = remote.commands.recv() => {
                        let Some(command) = command else { break };
                        let command: Value = serde_json::from_slice(&command).unwrap();
                        let params = &command["params"];
                        noted.lock().unwrap().push(format!(
                            "{} {} {}",
                            command["method"].as_str().unwrap_or_default(),
                            command["sessionId"].as_str().unwrap_or("browser"),
                            params["targetId"].as_str().or(params["url"].as_str()).unwrap_or_default()
                        ).trim_end().to_string());
                        let id = command["id"].clone();
                        let (before, reply, close) = match answer(&command) {
                            Reply::Answer(result) => (None, Some(json!({"id": id, "result": result})), false),
                            Reply::EventThen(event, result) => {
                                (Some(event), Some(json!({"id": id, "result": result})), false)
                            }
                            Reply::Refuse(message) => {
                                (None, Some(json!({"id": id, "error": {"message": message}})), false)
                            }
                            Reply::AnswerThenClose(result) => {
                                (None, Some(json!({"id": id, "result": result})), true)
                            }
                            Reply::Silent => (None, None, false),
                        };
                        for message in before.into_iter().chain(reply) {
                            if remote.replies.send(send(message)).await.is_err() {
                                return;
                            }
                        }
                        if close {
                            return;
                        }
                    }
                    _ = tick.tick(), if chatty => {
                        let event = json!({"method": "Page.frameStartedLoading", "params": {}});
                        if remote.replies.send(send(event)).await.is_err() {
                            return;
                        }
                    }
                }
            }
        });
        (pipe, seen)
    }

    /// A stand-in that answers like a browser with one page, `T0`: new pages are `T1`, `T2`, …,
    /// attaching to target `Tn` gives session `Sn`, and every other command succeeds.
    pub(crate) fn answering(command: &Value) -> Reply {
        let params = &command["params"];
        match command["method"].as_str().unwrap_or_default() {
            "Target.createTarget" => Reply::Answer(json!({"targetId": "T1"})),
            "Target.attachToTarget" => {
                let target = params["targetId"].as_str().unwrap_or_default();
                Reply::Answer(json!({"sessionId": target.replacen('T', "S", 1)}))
            }
            // Session `Sn` shows page `Tn`, whose main frame has the page's id.
            "Page.getFrameTree" => {
                let session = command["sessionId"].as_str().unwrap_or("S0");
                Reply::Answer(json!({"frameTree": {"frame": {
                    "id": session.replacen('S', "T", 1), "loaderId": "L0"
                }}}))
            }
            // The context is reported, as a browser does, before the answer.
            "Page.createIsolatedWorld" => Reply::EventThen(
                json!({"method": "Runtime.executionContextCreated",
                "sessionId": command["sessionId"],
                "params": {"context": {
                    "id": 7, "name": params["worldName"], "uniqueId": "U7",
                    "auxData": {"frameId": params["frameId"]}
                }}}),
                json!({"executionContextId": 7}),
            ),
            "Target.getTargets" => Reply::Answer(json!({"targetInfos": [
                {"targetId": "T0", "type": "page", "url": "about:blank", "title": ""}
            ]})),
            _ => Reply::Answer(json!({})),
        }
    }

    pub(crate) fn lines(seen: &Seen, keep: impl Fn(&str) -> bool) -> Vec<String> {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|line| keep(line.as_str()))
            .cloned()
            .collect()
    }

    pub(crate) const LISTENING: &str =
        "DevTools listening on ws://127.0.0.1:9222/devtools/browser/0a1b2c3d-secret";

    fn run_os_tool(program: &str, args: &[&str]) -> String {
        let mut command = std::process::Command::new(program);
        command.args(args);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let output = command
            .output()
            .unwrap_or_else(|error| panic!("could not run {program}: {error}"));
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// The process ids listening on a TCP port, IPv4 or IPv6, as the operating system's own tool
    /// reports them. Panics when the tool cannot be run: the test must not pass unseen.
    pub(crate) fn listening_pids() -> Vec<u32> {
        if cfg!(windows) {
            // "  TCP    127.0.0.1:9222    0.0.0.0:0    LISTENING    1234"
            run_os_tool("netstat", &["-ano", "-p", "TCP"])
                .lines()
                .chain(run_os_tool("netstat", &["-ano", "-p", "TCPv6"]).lines())
                .filter(|line| line.contains("LISTENING"))
                .filter_map(|line| line.split_whitespace().last()?.parse().ok())
                .collect()
        } else if cfg!(target_os = "macos") {
            // `-F p`: one "p<pid>" line per process.
            run_os_tool("lsof", &["-nP", "-iTCP", "-sTCP:LISTEN", "-F", "p"])
                .lines()
                .filter_map(|line| line.strip_prefix('p')?.parse().ok())
                .collect()
        } else {
            // users:(("chrome",pid=123,fd=45))
            run_os_tool("ss", &["-Hltnp"])
                .split("pid=")
                .skip(1)
                .filter_map(|rest| {
                    rest.split(|c: char| !c.is_ascii_digit())
                        .next()?
                        .parse()
                        .ok()
                })
                .collect()
        }
    }

    /// Every process id the operating system lists.
    fn all_processes() -> Vec<(u32, u32)> {
        let listing = if cfg!(windows) {
            run_os_tool(
                "powershell",
                &[
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "Get-CimInstance Win32_Process | ForEach-Object { \"$($_.ProcessId) $($_.ParentProcessId)\" }",
                ],
            )
        } else {
            run_os_tool("ps", &["-A", "-o", "pid=", "-o", "ppid="])
        };
        listing
            .lines()
            .filter_map(|line| {
                let mut parts = line.split_whitespace();
                Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
            })
            .collect()
    }

    /// `root` and every process descended from it.
    pub(crate) fn process_tree(root: u32) -> Vec<u32> {
        let pairs = all_processes();
        let mut tree = vec![root];
        let mut index = 0;
        while index < tree.len() {
            let parent = tree[index];
            for (pid, ppid) in &pairs {
                if *ppid == parent && *pid != parent && !tree.contains(pid) {
                    tree.push(*pid);
                }
            }
            index += 1;
        }
        tree
    }

    /// Whether a process with this id exists now.
    pub(crate) fn process_exists(pid: u32) -> bool {
        all_processes().iter().any(|(known, _)| *known == pid)
    }
}
