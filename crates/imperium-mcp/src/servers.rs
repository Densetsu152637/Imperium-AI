//! A session's MCP servers: starting them, listing their tools, and calling them.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use imperium_api::{PromptInfo, Sampler, SamplingFuture, SamplingRequest, ToolSpec};
use imperium_tools::{CapClass, CapScope, EndWatch, Ended, RunSpec, SpawnIo, Supervised};
use serde_json::{Value, json};
use tokio::process::Command;

use crate::client::{Client, McpError, PROTOCOL_VERSION, Sampling, TokenSource};
use crate::extras::{self, ToolKind};
use crate::sampling::MAX_REQUESTS_PER_CALL;

/// How to reach a server.
#[derive(Clone, PartialEq, Eq)]
pub enum Launch {
    /// A local process speaking MCP on stdin and stdout.
    Stdio {
        command: String,
        args: Vec<String>,
        env: Vec<(String, String)>,
        cwd: Option<PathBuf>,
    },
    /// A streamable-HTTP endpoint.
    Http {
        url: String,
        headers: Vec<(String, String)>,
    },
}

/// Names, never values: what `Debug` shows of a launch's environment and headers, which may hold
/// secrets.
struct Hidden<'a>(Vec<&'a str>);

impl std::fmt::Debug for Hidden<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map()
            .entries(self.0.iter().map(|name| (name, &"<hidden>")))
            .finish()
    }
}

/// `Debug` shows the names of the environment and headers but not their values.
impl std::fmt::Debug for Launch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Launch::Stdio {
                command,
                args,
                env,
                cwd,
            } => f
                .debug_struct("Stdio")
                .field("command", command)
                .field("args", args)
                .field(
                    "env",
                    &Hidden(env.iter().map(|(key, _)| key.as_str()).collect()),
                )
                .field("cwd", cwd)
                .finish(),
            Launch::Http { url, headers } => f
                .debug_struct("Http")
                .field("url", url)
                .field(
                    "headers",
                    &Hidden(headers.iter().map(|(key, _)| key.as_str()).collect()),
                )
                .finish(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerSpec {
    /// Unique per session; tools are named `mcp__<name>__<tool>`.
    pub name: String,
    pub launch: Launch,
    /// Tools that run without asking (by MCP tool name, or `*` for all).
    pub allow: Vec<String>,
    pub timeout: Duration,
    /// Whether the server may ask the session's model to write replies (sampling). Each
    /// request still waits for the user's approval; off unless the user's own config turns it on.
    pub sampling: bool,
}

/// A tool offered by a connected server.
#[derive(Debug, Clone, PartialEq)]
pub struct McpTool {
    pub server: String,
    pub name: String,
    /// `mcp__<server>__<tool>`, the name models call.
    pub qualified: String,
    pub description: String,
    pub input_schema: Value,
    /// Runs without the user's approval (from the server's `allow` list).
    pub allowed: bool,
    /// One of the server's own tools, or an extra tool for its resources or prompts.
    pub kind: ToolKind,
}

/// The sampler for one tool call: a few requests at most, and none after one was declined or
/// failed.
struct Limited<'a> {
    inner: &'a dyn Sampler,
    asked: AtomicUsize,
    stopped: AtomicBool,
}

impl Sampler for Limited<'_> {
    fn sample<'a>(&'a self, request: SamplingRequest) -> SamplingFuture<'a> {
        Box::pin(async move {
            if self.stopped.load(Ordering::SeqCst) {
                return Err(
                    "sampling was stopped for this call after an earlier request was \
                            declined or failed"
                        .into(),
                );
            }
            if self.asked.fetch_add(1, Ordering::SeqCst) >= MAX_REQUESTS_PER_CALL {
                self.stopped.store(true, Ordering::SeqCst);
                return Err(format!(
                    "at most {MAX_REQUESTS_PER_CALL} sampling requests are allowed per tool call"
                ));
            }
            let reply = self.inner.sample(request).await;
            if reply.is_err() {
                self.stopped.store(true, Ordering::SeqCst);
            }
            reply
        })
    }
}

/// How often a server a cap stopped is started again, and over what time: the next call after a
/// stop starts it, at most this many times in this window, and then it stays failed until the
/// session starts it again.
const RESTARTS: usize = 3;
const RESTART_WINDOW: Duration = Duration::from_secs(10 * 60);

/// The part of a server that a restart replaces.
struct Live {
    client: Arc<Client>,
    /// The server process for stdio servers; dropping it stops the server and what it started.
    process: Option<Supervised>,
}

struct Server {
    name: String,
    spec: ServerSpec,
    auth: Option<Arc<dyn TokenSource>>,
    tools: Vec<McpTool>,
    /// The prompts it listed when it started, for slash commands.
    prompts: Vec<PromptInfo>,
    live: tokio::sync::Mutex<Live>,
    restarts: Mutex<Restarts>,
}

/// When a cap-stopped server was started again, and whether it has been given up on.
#[derive(Default)]
struct Restarts {
    /// The starts inside the window, newest last.
    starts: VecDeque<Instant>,
    /// Set when a start was refused: no start is made again, whatever time has passed, until the
    /// session starts the server (a new [`Server`]).
    given_up: bool,
}

impl Restarts {
    /// Whether the server may be started again at `now`, and counts the start when it may.
    fn allow(&mut self, now: Instant) -> bool {
        if self.given_up {
            return false;
        }
        while self
            .starts
            .front()
            .is_some_and(|at| now.duration_since(*at) > RESTART_WINDOW)
        {
            self.starts.pop_front();
        }
        if self.starts.len() >= RESTARTS {
            self.given_up = true;
            return false;
        }
        self.starts.push_back(now);
        true
    }
}

impl Server {
    /// The client to ask, with a view of how its process ends. A stdio server that a cap stopped
    /// is started again first, unless it has been started [`RESTARTS`] times in the last
    /// [`RESTART_WINDOW`]: then the call fails with the reason, and the server stays failed
    /// (for good, not for another window) until the session starts it again.
    async fn client(&self) -> Result<(Arc<Client>, Option<EndWatch>), String> {
        let mut live = self.live.lock().await;
        let stopped = match live.process.as_ref().and_then(Supervised::ended) {
            Some(Ended::Limited(text)) => text,
            _ => {
                let watch = live.process.as_ref().map(Supervised::watch);
                return Ok((Arc::clone(&live.client), watch));
            }
        };
        {
            let allowed = self
                .restarts
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .allow(Instant::now());
            if !allowed {
                return Err(format!(
                    "MCP server {} stays failed: {stopped} It was stopped {RESTARTS} times in \
                        {} minutes and is not started again until the session starts it.",
                    self.name,
                    RESTART_WINDOW.as_secs() / 60
                ));
            }
        }
        let (client, process) = launch(&self.spec, self.auth.clone()).await?;
        if let Err(error) = initialize(&client, &self.spec).await {
            let reason = failed_start(process.as_ref(), error.to_string()).await;
            return Err(format!(
                "MCP server {} did not restart: {reason}",
                self.name
            ));
        }
        live.client = Arc::clone(&client);
        live.process = process;
        let watch = live.process.as_ref().map(Supervised::watch);
        Ok((client, watch))
    }

    /// The text for a call that failed on the transport when a cap stopped the server (the
    /// process's ending can trail its pipe closing a little).
    ///
    /// `watch` is the view of the process the call talked to, taken before the call: another call
    /// may have started the server again since, and the cap's text is the old process's.
    async fn stopped_by_cap(watch: Option<&EndWatch>) -> Option<String> {
        let watch = watch?;
        if let Some(Ended::Limited(text)) = watch.ended() {
            return Some(text);
        }
        // Not yet known: the pipe closed first. A short wait settles it; a server that just
        // died of something else costs this much.
        match watch.ended_within(SETTLE).await {
            Some(Ended::Limited(text)) => Some(text),
            _ => None,
        }
    }
}

/// How long a server's ending is waited for after its pipe closed: the process's ending can
/// trail it a little.
const SETTLE: Duration = Duration::from_millis(500);

/// Why a start failed: the cap's own text when a cap stopped the process meanwhile
/// (`failed: memory limit ...`), else `error`.
async fn failed_start(process: Option<&Supervised>, error: String) -> String {
    match process {
        Some(process) => match process.ended_within(SETTLE).await {
            Some(Ended::Limited(text)) => format!("failed: {text}"),
            _ => error,
        },
        None => error,
    }
}

/// The MCP servers connected for one session.
#[derive(Default)]
pub struct McpServers {
    servers: Vec<Server>,
}

impl std::fmt::Debug for McpServers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServers")
            .field(
                "tools",
                &self.tools().map(|tool| &tool.qualified).collect::<Vec<_>>(),
            )
            .finish()
    }
}

/// A server that could not be started, with the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    pub server: String,
    pub reason: String,
}

impl McpServers {
    /// Starts every server concurrently. Servers that fail are reported, not fatal.
    pub async fn connect(specs: Vec<ServerSpec>) -> (Self, Vec<Failed>) {
        McpServers::connect_with(specs, HashMap::new()).await
    }

    /// Like [`McpServers::connect`], giving each HTTP server named in `auths` the OAuth access
    /// tokens of its [`TokenSource`]. Connecting never starts a sign-in: a server that needs one
    /// fails with a reason that says so.
    pub async fn connect_with(
        specs: Vec<ServerSpec>,
        auths: HashMap<String, Arc<dyn TokenSource>>,
    ) -> (Self, Vec<Failed>) {
        let attempts = futures_util::future::join_all(specs.into_iter().map(|spec| {
            let auth = auths.get(&spec.name).cloned();
            async move {
                let name = spec.name.clone();
                (name, start(spec, auth).await)
            }
        }))
        .await;
        let mut servers = McpServers::default();
        let mut failed = Vec::new();
        for (server, attempt) in attempts {
            match attempt {
                Ok(connected) => servers.servers.push(connected),
                Err(reason) => failed.push(Failed { server, reason }),
            }
        }
        (servers, failed)
    }

    pub fn tools(&self) -> impl Iterator<Item = &McpTool> {
        self.servers.iter().flat_map(|server| &server.tools)
    }

    /// Tool definitions for the model.
    pub fn tool_specs(&self) -> Vec<ToolSpec> {
        self.tools()
            .map(|tool| ToolSpec {
                name: tool.qualified.clone(),
                description: format!("[MCP {}] {}", tool.server, tool.description),
                parameters: tool.input_schema.clone(),
            })
            .collect()
    }

    /// The prompts of every connected server, for slash commands. Two servers' prompts can end
    /// up with the same command name once their names are cleaned and cut (`a.b` and `a_b`);
    /// the first server's keeps it, as [`get_prompt`](Self::get_prompt) finds that one.
    pub fn prompts(&self) -> Vec<PromptInfo> {
        let mut seen = std::collections::HashSet::new();
        self.servers
            .iter()
            .flat_map(|server| server.prompts.iter())
            .filter(|prompt| seen.insert(prompt.command.as_str()))
            .cloned()
            .collect()
    }

    /// Fills in the prompt called `command` (`mcp__<server>__<prompt>`) with `arguments`
    /// (declared name, value) through `prompts/get`, and returns its messages as text framed as
    /// untrusted. It only reads the prompt: nothing in it is run.
    pub async fn get_prompt(
        &self,
        command: &str,
        arguments: Vec<(String, String)>,
    ) -> Result<String, String> {
        let (server, prompt) = self
            .servers
            .iter()
            .find_map(|server| {
                let prompt = server
                    .prompts
                    .iter()
                    .find(|prompt| prompt.command == command)?;
                Some((server, prompt))
            })
            .ok_or_else(|| format!("unknown MCP prompt {command}"))?;
        let given: serde_json::Map<String, Value> = arguments
            .into_iter()
            .map(|(name, value)| (name, Value::String(value)))
            .collect();
        let (client, watch) = server.client().await?;
        let got = match client
            .request(
                "prompts/get",
                json!({"name": prompt.name, "arguments": given}),
            )
            .await
        {
            Ok(got) => got,
            Err(error) => {
                return Err(Server::stopped_by_cap(watch.as_ref())
                    .await
                    .unwrap_or_else(|| error.to_string()));
            }
        };
        Ok(extras::frame_invoked(
            &server.name,
            &prompt.name,
            &extras::prompt_text(&got),
        ))
    }

    pub fn find(&self, qualified: &str) -> Option<&McpTool> {
        self.tools().find(|tool| tool.qualified == qualified)
    }

    /// Calls a tool with JSON `arguments` and returns its content as text; a tool-reported
    /// error is returned as `Err`.
    pub async fn call(
        &self,
        qualified: &str,
        arguments: &str,
        sampler: Option<&dyn Sampler>,
    ) -> Result<String, String> {
        let (server, tool) = self
            .servers
            .iter()
            .find_map(|server| {
                let tool = server
                    .tools
                    .iter()
                    .find(|tool| tool.qualified == qualified)?;
                Some((server, tool))
            })
            .ok_or_else(|| format!("unknown MCP tool {qualified}"))?;
        let arguments: Value = if arguments.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(arguments)
                .map_err(|error| format!("invalid arguments: {error}"))?
        };
        let limited = sampler.map(|inner| Limited {
            inner,
            asked: AtomicUsize::new(0),
            stopped: AtomicBool::new(false),
        });
        let sampling = limited.as_ref().map(|sampler| Sampling {
            sampler,
            server: &server.name,
        });
        // A stdio server a cap stopped is started again here, within the restart rule.
        let (client, watch) = server.client().await?;
        let ask =
            |method: &'static str, params: Value| client.request_with(method, params, sampling);
        // Set when a request failed on the transport rather than the server answering: the
        // case in which a cap may have stopped the server.
        let transport = AtomicBool::new(false);
        let fail = |error: McpError| {
            transport.store(true, Ordering::SeqCst);
            error.to_string()
        };
        let page = |arguments: &Value| match arguments.get("cursor").and_then(Value::as_str) {
            Some(cursor) => json!({"cursor": cursor}),
            None => json!({}),
        };
        let result: Result<String, String> = async {
            match tool.kind {
                ToolKind::Remote => {
                    let result = ask(
                        "tools/call",
                        json!({"name": tool.name, "arguments": arguments}),
                    )
                    .await
                    .map_err(fail)?;
                    let text = content_text(&result);
                    if result.get("isError").and_then(Value::as_bool) == Some(true) {
                        Err(text)
                    } else {
                        Ok(text)
                    }
                }
                ToolKind::ResourcesList => {
                    let params = page(&arguments);
                    let first = params.get("cursor").is_none();
                    let listed = ask("resources/list", params).await.map_err(fail)?;
                    // Templates come with the first page; a server without them is not an error.
                    let templates = if first {
                        ask("resources/templates/list", json!({})).await.ok()
                    } else {
                        None
                    };
                    Ok(extras::frame(
                        "listing",
                        &server.name,
                        ("of", "resources"),
                        &extras::resources_listing(&listed, templates.as_ref()),
                    ))
                }
                ToolKind::ResourcesRead => {
                    let uri = arguments
                        .get("uri")
                        .and_then(Value::as_str)
                        .filter(|uri| !uri.is_empty())
                        .ok_or("uri is required")?;
                    let read = ask("resources/read", json!({"uri": uri}))
                        .await
                        .map_err(fail)?;
                    Ok(extras::frame(
                        "resource",
                        &server.name,
                        ("uri", uri),
                        &extras::resource_text(&read),
                    ))
                }
                ToolKind::PromptsList => {
                    let listed = ask("prompts/list", page(&arguments)).await.map_err(fail)?;
                    Ok(extras::frame(
                        "listing",
                        &server.name,
                        ("of", "prompts"),
                        &extras::prompts_listing(&listed),
                    ))
                }
                ToolKind::PromptsGet => {
                    let name = arguments
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|name| !name.is_empty())
                        .ok_or("name is required")?;
                    // Prompt arguments are text; other JSON values are sent as their JSON.
                    let given: serde_json::Map<String, Value> = arguments
                        .get("arguments")
                        .and_then(Value::as_object)
                        .into_iter()
                        .flatten()
                        .map(|(key, value)| {
                            let text = value
                                .as_str()
                                .map_or_else(|| value.to_string(), str::to_string);
                            (key.clone(), Value::String(text))
                        })
                        .collect();
                    let got = ask("prompts/get", json!({"name": name, "arguments": given}))
                        .await
                        .map_err(fail)?;
                    Ok(extras::frame(
                        "prompt",
                        &server.name,
                        ("name", name),
                        &extras::prompt_text(&got),
                    ))
                }
            }
        }
        .await;
        match result {
            // A call in flight when a cap stopped the server fails with the cap's own text.
            Err(message) if transport.load(Ordering::SeqCst) => {
                Err(Server::stopped_by_cap(watch.as_ref())
                    .await
                    .unwrap_or(message))
            }
            other => other,
        }
    }
}

/// Set in the environment of every stdio server a session starts. `imperium mcp-serve` refuses
/// to run when it is set (unless it serves a remote daemon), whatever the command line looked
/// like. (The CLI keeps a copy of the name.)
pub const CHILD_MARK: &str = "IMPERIUM_MCP_CHILD";

/// A reserved entry of a stdio server's `env`: when present the server starts with a cleared
/// environment plus [`plugin_child_env`] and the rest of its `env`, not the daemon's. The daemon
/// sets it for the servers of plugins under `<config>/plugins`; it is never passed on.
pub const CLEAN_ENV: &str = "IMPERIUM_PLUGIN_CLEAN_ENV";

/// The mark every process the daemon spawns carries (`imperium_tools::SPAWNED_MARK`).
const SPAWNED_MARK: &str = "IMPERIUM_SPAWNED_BY_DAEMON";

/// The only variables of the daemon's own environment a plugin's hook or stdio server inherits:
/// `PATH`, `HOME` or `USERPROFILE`, `SYSTEMROOT`, `TEMP`, `TMP`, `LANG`, `LC_*`, `TERM`, and on
/// Windows `APPDATA`, `LOCALAPPDATA`, `PATHEXT` and `COMSPEC`; and the spawned-by-daemon mark.
/// Nothing else: not `IMPERIUM_*`, the daemon's token, or any secret in its environment.
pub fn plugin_child_env() -> Vec<(String, String)> {
    let allowed = |name: &str| {
        let upper = name.to_ascii_uppercase();
        matches!(
            upper.as_str(),
            "PATH" | "HOME" | "USERPROFILE" | "SYSTEMROOT" | "TEMP" | "TMP" | "LANG" | "TERM"
        ) || upper.starts_with("LC_")
            || (cfg!(windows)
                && matches!(
                    upper.as_str(),
                    "APPDATA" | "LOCALAPPDATA" | "PATHEXT" | "COMSPEC"
                ))
    };
    let mut env: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(key, _)| allowed(key))
        .collect();
    env.push((SPAWNED_MARK.to_string(), "1".to_string()));
    env
}

/// Whether a stdio launch runs `imperium mcp-serve` (the harness or the tools bridge): the
/// `imperium` binary, in any spelling of its path or `.exe`, and the `mcp-serve` word, in the
/// arguments or inside a single shell-style argument such as `imperium mcp-serve --tools`.
pub fn is_own_bridge(command: &str, args: &[String]) -> bool {
    let words: Vec<String> = std::iter::once(command)
        .chain(args.iter().map(String::as_str))
        .flat_map(str::split_whitespace)
        .map(|word| {
            let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
            let name = name
                .trim_matches(|c| c == '"' || c == '\'')
                .to_ascii_lowercase();
            name.strip_suffix(".exe").unwrap_or(&name).to_string()
        })
        .collect();
    words
        .iter()
        .any(|word| word == "imperium" || word == "imperium-cli")
        && words.iter().any(|word| word == "mcp-serve")
}

/// What a server reports when it needs a sign-in the user has not done (or that expired).
pub const NEEDS_SIGN_IN: &str = "needs sign-in";

async fn start(spec: ServerSpec, auth: Option<Arc<dyn TokenSource>>) -> Result<Server, String> {
    // Imperium's own server bridge is for outside agents. A session that connected to it would
    // call back into the daemon it runs in.
    if let Launch::Stdio { command, args, .. } = &spec.launch
        && is_own_bridge(command, args)
    {
        return Err(format!(
            "{} is Imperium's own MCP server (`imperium mcp-serve`), which is for other \
                agents to use Imperium: it is not started from inside Imperium, so tool \
                calls cannot loop back into this daemon",
            spec.name
        ));
    }
    let (client, process) = launch(&spec, auth.clone()).await?;
    let (tools, prompts) = match initialize(&client, &spec).await {
        Ok(listed) => listed,
        Err(error) => {
            let reason = match error {
                McpError::AuthRequired(_) if auth.is_some() => format!(
                    "{NEEDS_SIGN_IN}: run `imperium mcp login {}` or use Sign in on the server in Connectors",
                    spec.name
                ),
                McpError::AuthRequired(_) => {
                    "the server answered 401: its credentials were refused".to_string()
                }
                other => other.to_string(),
            };
            // A cap that stopped the server meanwhile is the reason, not the closed pipe.
            return Err(failed_start(process.as_ref(), reason).await);
        }
    };
    Ok(Server {
        name: spec.name.clone(),
        spec,
        auth,
        tools,
        prompts,
        live: tokio::sync::Mutex::new(Live { client, process }),
        restarts: Mutex::default(),
    })
}

/// Connects to the server `spec` names: a stdio one starts as a process in its unit (the `mcp`
/// class, with the caps the user set for it by name or for the class), an HTTP one needs no
/// process. The server has not been spoken to yet.
async fn launch(
    spec: &ServerSpec,
    auth: Option<Arc<dyn TokenSource>>,
) -> Result<(Arc<Client>, Option<Supervised>), String> {
    let (client, process) = match &spec.launch {
        Launch::Stdio {
            command,
            args,
            env,
            cwd,
        } => {
            let mut process = Command::new(command);
            // A server inherits nothing beyond stdio (not a terminal pane's pseudo terminal
            // that another thread has not yet marked close-on-exec).
            imperium_ipc::close_inherited_on_exec(process.as_std_mut());
            let clean = env.iter().any(|(key, _)| key == CLEAN_ENV);
            if clean {
                process.env_clear().envs(plugin_child_env());
            }
            // The GitHub CLI's login is not inherited; a server that needs a token gets it from its
            // own configured variables, which are set below.
            for name in ["GH_TOKEN", "GITHUB_TOKEN", "GH_CONFIG_DIR"] {
                process.env_remove(name);
            }
            process
                .args(args)
                .envs(
                    env.iter()
                        .filter(|(key, _)| key != CLEAN_ENV)
                        .map(|(key, value)| (key, value)),
                )
                // Set after the configured variables, so they cannot clear it: a started
                // `imperium mcp-serve` sees it and refuses to serve its own daemon.
                .env(CHILD_MARK, "1");
            if let Some(cwd) = cwd {
                process.current_dir(cwd);
            }
            let scope = CapScope {
                server: Some(spec.name.clone()),
                ..CapScope::default()
            };
            let label = format!("MCP server {}: {command}", spec.name);
            let run = RunSpec::new(CapClass::Mcp, &label, &scope, None).with_clean_env(clean);
            // Nothing the server prints on stderr is read, so it goes nowhere.
            let io = SpawnIo::new(Stdio::piped(), Stdio::piped(), Stdio::null());
            let started = imperium_tools::start_supervised(process, run, io)
                .map_err(|error| format!("could not start {command}: {error}"))?;
            let (Some(stdin), Some(stdout)) = (started.stdin, started.stdout) else {
                return Err("the server's standard streams are unavailable".into());
            };
            (
                Client::over_stream(stdout, stdin, spec.timeout),
                Some(started.process),
            )
        }
        Launch::Http { url, headers } => (
            Client::over_http_with(url.clone(), headers.clone(), spec.timeout, auth),
            None,
        ),
    };
    if spec.sampling {
        client.allow_sampling();
    }
    Ok((Arc::new(client), process))
}

async fn initialize(
    client: &Client,
    spec: &ServerSpec,
) -> Result<(Vec<McpTool>, Vec<PromptInfo>), McpError> {
    let init = client
        .request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": if spec.sampling { json!({"sampling": {}}) } else { json!({}) },
                "clientInfo": {"name": "imperium", "version": env!("CARGO_PKG_VERSION")},
            }),
        )
        .await?;
    let Some(capabilities) = init.get("capabilities") else {
        return Err(McpError::Protocol(
            "initialize returned no capabilities".into(),
        ));
    };
    client
        .notify("notifications/initialized", json!({}))
        .await?;
    let mut tools = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let params = cursor
            .as_ref()
            .map_or_else(|| json!({}), |c| json!({"cursor": c}));
        let page = client.request("tools/list", params).await?;
        for tool in page
            .get("tools")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(name) = tool.get("name").and_then(Value::as_str) else {
                continue;
            };
            tools.push(McpTool {
                server: spec.name.clone(),
                name: name.to_string(),
                qualified: qualified_name(&spec.name, name),
                description: tool
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                input_schema: tool
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "object"})),
                allowed: spec
                    .allow
                    .iter()
                    .any(|allowed| allowed == "*" || allowed == name),
                kind: ToolKind::Remote,
            });
        }
        cursor = page
            .get("nextCursor")
            .and_then(Value::as_str)
            .map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    // A server that offers resources or prompts gets tools to list and read them. They are
    // named like its own tools, so the agent's MCP allowlist, the local-files lock, the
    // permission rules, and the server's `allow` list govern them the same way.
    let extra = [
        (
            "resources",
            [ToolKind::ResourcesList, ToolKind::ResourcesRead],
        ),
        ("prompts", [ToolKind::PromptsList, ToolKind::PromptsGet]),
    ];
    for (capability, kinds) in extra {
        if capabilities.get(capability).is_none() {
            continue;
        }
        for kind in kinds {
            let Some(name) = kind.tool_name() else {
                continue;
            };
            let qualified = qualified_name(&spec.name, name);
            // A tool of the server's own with the same name wins.
            if tools.iter().any(|tool| tool.qualified == qualified) {
                continue;
            }
            tools.push(McpTool {
                server: spec.name.clone(),
                name: name.to_string(),
                qualified,
                description: kind.description().to_string(),
                input_schema: kind.schema(),
                allowed: spec
                    .allow
                    .iter()
                    .any(|allowed| allowed == "*" || allowed == name),
                kind,
            });
        }
    }
    // A server that offers prompts also offers them to the user as slash commands. A listing
    // that fails costs the commands, not the server.
    let prompts = if capabilities.get("prompts").is_some() {
        list_prompts(client, &spec.name).await
    } else {
        Vec::new()
    };
    Ok((tools, prompts))
}

/// Most pages of `prompts/list` read, so a server that never ends its listing cannot hold up
/// the session's start.
const MAX_PROMPT_PAGES: usize = 20;

/// Most prompts kept per server as slash commands.
const MAX_PROMPTS_PER_SERVER: usize = 200;

/// Most arguments kept per prompt.
pub(crate) const MAX_PROMPT_ARGUMENTS: usize = 32;

/// Most characters kept of a prompt's or argument's description (it is shown in a picker).
pub(crate) const MAX_DESCRIPTION_CHARS: usize = 300;

/// Longest name of a prompt or argument kept; a longer one is left out, not cut, so two long
/// names cannot become one.
pub(crate) const MAX_PROMPT_NAME_CHARS: usize = 128;

/// Every prompt of `server` (following `nextCursor`), as slash commands named
/// `mcp__<server>__<prompt>`. A prompt with no name, one whose command name another prompt
/// already has, and anything past the limits is left out; no further page is asked for once
/// [`MAX_PROMPTS_PER_SERVER`] prompts are held.
async fn list_prompts(client: &Client, server: &str) -> Vec<PromptInfo> {
    let mut prompts: Vec<PromptInfo> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut cursor: Option<String> = None;
    'pages: for _ in 0..MAX_PROMPT_PAGES {
        let params = cursor
            .as_ref()
            .map_or_else(|| json!({}), |c| json!({"cursor": c}));
        let Ok(page) = client.request("prompts/list", params).await else {
            break;
        };
        for prompt in extras::prompt_infos(&page, server) {
            if seen.insert(prompt.command.clone()) {
                prompts.push(prompt);
                if prompts.len() >= MAX_PROMPTS_PER_SERVER {
                    break 'pages;
                }
            }
        }
        cursor = page
            .get("nextCursor")
            .and_then(Value::as_str)
            .map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    prompts
}

/// `mcp__<server>__<tool>`, with characters model APIs reject replaced and the length capped
/// at 64.
pub fn qualified_name(server: &str, tool: &str) -> String {
    let clean = |text: &str| -> String {
        text.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    let mut name = format!("mcp__{}__{}", clean(server), clean(tool));
    name.truncate(64);
    name
}

/// The text of a tool result's content blocks; non-text blocks are described.
fn content_text(result: &Value) -> String {
    let blocks = result.get("content").and_then(Value::as_array);
    let mut parts: Vec<String> = blocks
        .into_iter()
        .flatten()
        .map(|block| match block.get("type").and_then(Value::as_str) {
            Some("text") => block
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            Some("resource") => block
                .pointer("/resource/text")
                .and_then(Value::as_str)
                .map_or_else(
                    || {
                        format!(
                            "[resource {}]",
                            block.pointer("/resource/uri").unwrap_or(&Value::Null)
                        )
                    },
                    str::to_string,
                ),
            Some(kind) => format!(
                "[{kind} {}]",
                block
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .unwrap_or("content")
            ),
            None => String::new(),
        })
        .collect();
    if parts.is_empty()
        && let Some(structured) = result.get("structuredContent")
    {
        parts.push(structured.to_string());
    }
    parts.join("\n")
}

#[cfg(test)]
mod tests {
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
}
