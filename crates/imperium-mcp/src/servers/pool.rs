//! The set of configured servers and the calls made through them.

use super::limits::Limited;
use super::server::Server;
use super::spawn::start;
use super::{McpTool, ServerSpec, content_text};
use crate::client::{McpError, Sampling, TokenSource};
use crate::extras::{self, ToolKind};
use imperium_api::{PromptInfo, Sampler, ToolSpec};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// The MCP servers connected for one session.
#[derive(Default)]
pub struct McpServers {
    pub(super) servers: Vec<Server>,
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
pub(super) const SPAWNED_MARK: &str = "IMPERIUM_SPAWNED_BY_DAEMON";
