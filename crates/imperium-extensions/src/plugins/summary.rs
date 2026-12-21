//! What a plugin would run, as a summary that can be shown, compared and digested, and the
//! reading of the `${VAR}` references in its server definitions.

use std::collections::BTreeSet;
use std::path::Path;

use imperium_api::encoding::hex;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::Plugin;

/// What a plugin would run, for showing before it is installed, comparing with an approved
/// version, and digesting.
#[derive(Debug, Clone, Serialize)]
pub struct RunSummary {
    /// The hooks the plugin would run.
    pub hooks: Vec<HookRun>,
    /// The MCP servers the plugin would start.
    pub servers: Vec<ServerRun>,
    /// The Ratio packages of the plugin's `harnesses/` folder (their names; the content hash
    /// covers the files). Left out of the canonical JSON when empty, so the digest of a plugin
    /// without harnesses is what it was before they counted.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub harnesses: Vec<String>,
    /// The plugin folder the commands and URLs above are expanded with. Shown strings keep it;
    /// the canonical JSON and the digest put `${CLAUDE_PLUGIN_ROOT}` back, so the same plugin
    /// in another folder has the same digest.
    #[serde(skip)]
    root: String,
}

/// Equal when the canonical JSON is: the plugin folder does not count, as for the digest.
impl PartialEq for RunSummary {
    fn eq(&self, other: &Self) -> bool {
        self.canonical_json() == other.canonical_json()
    }
}

impl Eq for RunSummary {}

impl RunSummary {
    /// Whether any hook or server starts a launcher that fetches code (`npx`, `uvx`, `@latest`).
    /// A missing flag is no guarantee: any script can download and run code on its own.
    pub fn has_launcher(&self) -> bool {
        self.hooks.iter().any(|hook| hook.launcher)
            || self.servers.iter().any(|server| server.launcher)
    }

    /// The summary as canonical JSON (sorted keys, no insignificant whitespace), with the plugin
    /// folder written as `${CLAUDE_PLUGIN_ROOT}` so it does not depend on where the plugin is.
    pub fn canonical_json(&self) -> String {
        let mut value = serde_json::to_value(self).unwrap_or(Value::Null);
        if !self.root.is_empty() {
            unroot(&mut value, &self.root);
        }
        canonical_json(&value)
    }

    /// The SHA-256 of [`RunSummary::canonical_json`], as lowercase hex.
    pub fn digest(&self) -> String {
        hex(&Sha256::digest(self.canonical_json().as_bytes()))
    }
}

fn unroot(value: &mut Value, root: &str) {
    match value {
        Value::String(text) => *text = text.replace(root, "${CLAUDE_PLUGIN_ROOT}"),
        Value::Array(items) => items.iter_mut().for_each(|item| unroot(item, root)),
        Value::Object(map) => map.values_mut().for_each(|item| unroot(item, root)),
        _ => {}
    }
}

/// One hook a plugin would run, for showing before it is installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HookRun {
    /// The Imperium event name (`tool.before`).
    pub event: String,
    /// The tool names the hook applies to.
    pub matcher: String,
    /// The command line with `${CLAUDE_PLUGIN_ROOT}` expanded; empty for an HTTP hook. With
    /// `args` it is the program they are passed to.
    pub command: String,
    /// The argument list of a hook that runs without a shell, each `${CLAUDE_PLUGIN_ROOT}`
    /// expanded. Left out of the canonical JSON when there is none, so only a plugin that uses
    /// `args` has a different digest than before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    /// Where an HTTP hook POSTs its payload.
    pub url: Option<String>,
    /// Starts a launcher that fetches more code.
    pub launcher: bool,
}

impl HookRun {
    /// The command to show: the command line as is, or, for a hook that runs without a shell,
    /// the program followed by its arguments, an argument with a space or quote in it between
    /// double quotes.
    pub fn command_line(&self) -> String {
        let Some(args) = &self.args else {
            return self.command.clone();
        };
        let quote = |text: &str| {
            if text.is_empty() || text.contains(|c: char| c.is_whitespace() || c == '"') {
                Value::String(text.to_string()).to_string()
            } else {
                text.to_string()
            }
        };
        let mut line = quote(&self.command);
        for arg in args {
            line.push(' ');
            line.push_str(&quote(arg));
        }
        line
    }
}

/// One MCP server a plugin would start, for showing before it is installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServerRun {
    /// The namespaced name (`<plugin>_<server>`).
    pub name: String,
    /// `stdio` or `http`.
    pub transport: String,
    /// The program a stdio server runs.
    pub command: Option<String>,
    /// The program's arguments.
    pub args: Vec<String>,
    /// Names, never values, of the environment a stdio server is given.
    pub env_names: Vec<String>,
    /// An HTTP server's address.
    pub url: Option<String>,
    /// Names, never values, of the headers an HTTP server sends.
    pub header_names: Vec<String>,
    /// `${VAR}` references in the definition, other than `CLAUDE_PLUGIN_ROOT`, sorted.
    pub variables: Vec<String>,
    /// Starts a launcher that fetches more code.
    pub launcher: bool,
}

/// Everything `plugin` would run: each hook (event, matcher, expanded command or URL) and each
/// server (command, arguments, URL, header names and `${VAR}` references), with the launcher
/// flag. Two loads of the same content give equal summaries and equal digests.
pub fn runs(plugin: &Plugin) -> RunSummary {
    RunSummary {
        hooks: plugin
            .hooks
            .iter()
            .map(|hook| {
                let tokens: Vec<&str> = match &hook.args {
                    Some(args) => std::iter::once(hook.command.as_str())
                        .chain(args.iter().map(String::as_str))
                        .collect(),
                    None => hook.command.split_whitespace().collect(),
                };
                HookRun {
                    event: hook.event.as_str().to_string(),
                    matcher: hook.matcher.clone(),
                    command: hook.command.clone(),
                    args: hook.args.clone(),
                    url: hook.http.as_ref().map(|http| http.url.clone()),
                    launcher: launches_fetched_code(&tokens),
                }
            })
            .collect(),
        servers: plugin.declared.clone(),
        harnesses: harness_names(&plugin.root),
        root: plugin.root.display().to_string(),
    }
}

/// The entries of `<root>/harnesses` (Ratio packages the plugin ships), sorted; a `harnesses`
/// that is itself a link is reported as one entry, so it still counts as code and is never
/// followed. Empty when the folder is missing or empty.
pub fn harness_names(root: &Path) -> Vec<String> {
    let folder = root.join("harnesses");
    if std::fs::symlink_metadata(&folder).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return vec!["(a link)".to_owned()];
    }
    let mut names: Vec<String> = std::fs::read_dir(&folder)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

impl Plugin {
    /// Whether loading the plugin runs code: a hook, an MCP server or a Ratio harness. Every
    /// check that asks whether a plugin needs approval uses this.
    pub fn runs_code(&self) -> bool {
        !self.hooks.is_empty() || !self.servers.is_empty() || !harness_names(&self.root).is_empty()
    }
}

/// A server definition as written, with only `${CLAUDE_PLUGIN_ROOT}` expanded.
pub(super) fn declare(name: &str, definition: &Value, plugin_root: &str) -> ServerRun {
    let mut variables = BTreeSet::new();
    let mut text = |value: &Value| -> Option<String> {
        let value = value.as_str()?;
        variables.extend(references(value));
        Some(value.replace("${CLAUDE_PLUGIN_ROOT}", plugin_root))
    };
    let command = definition.get("command").and_then(&mut text);
    let url = definition.get("url").and_then(&mut text);
    let args: Vec<String> = definition
        .get("args")
        .and_then(Value::as_array)
        .map(|args| args.iter().filter_map(&mut text).collect())
        .unwrap_or_default();
    let mut names = |key: &str| -> Vec<String> {
        let mut names = Vec::new();
        if let Some(map) = definition.get(key).and_then(Value::as_object) {
            for (name, value) in map {
                text(value);
                names.push(name.clone());
            }
        }
        names.sort();
        names
    };
    let env_names = names("env");
    let header_names = names("headers");
    let kind = definition.get("type").and_then(Value::as_str);
    let http = url.is_some()
        && command.is_none()
        && matches!(kind, None | Some("http" | "streamable-http"));
    let mut tokens: Vec<&str> = command.iter().map(String::as_str).collect();
    tokens.extend(args.iter().map(String::as_str));
    let launcher = launches_fetched_code(&tokens);
    ServerRun {
        name: name.to_string(),
        transport: if http { "http" } else { "stdio" }.to_string(),
        command,
        args,
        env_names,
        url,
        header_names,
        variables: variables.into_iter().collect(),
        launcher,
    }
}

/// Whether `name` is a plain variable name, `[A-Za-z_][A-Za-z0-9_]*`: the only kind a saved secret
/// can have (so `${a.b}` can never name another plugin's secret).
pub fn is_variable(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The variables a server needs a saved secret for: the required references in its `env` and
/// `headers` values.
pub(super) fn secret_variables(definition: &Value) -> Vec<String> {
    let mut found = BTreeSet::new();
    for key in ["env", "headers"] {
        if let Some(map) = definition.get(key).and_then(Value::as_object) {
            for value in map.values().filter_map(Value::as_str) {
                found.extend(required_references(value));
            }
        }
    }
    found.into_iter().collect()
}

/// `text` with each `${NAME:-default}` (not `CLAUDE_PLUGIN_ROOT`) replaced by its default.
pub(super) fn use_defaults(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else { break };
        out.push_str(&rest[..start]);
        match after[..end].split_once(":-") {
            Some((name, default)) if name != "CLAUDE_PLUGIN_ROOT" => out.push_str(default),
            _ => out.push_str(&rest[start..start + 2 + end + 1]),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// The `${NAME}` names in `text` that have no `:-default` and are plain variable names, except
/// `CLAUDE_PLUGIN_ROOT`.
pub(super) fn required_references(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else { break };
        let inner = &after[..end];
        if is_variable(inner) && inner != "CLAUDE_PLUGIN_ROOT" {
            found.push(inner.to_string());
        }
        rest = &after[end + 1..];
    }
    found
}

/// The `${NAME}` and `${NAME:-default}` names in `text`, except `CLAUDE_PLUGIN_ROOT`.
fn references(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else { break };
        let name = after[..end].split(":-").next().unwrap_or_default();
        if !name.is_empty() && name != "CLAUDE_PLUGIN_ROOT" {
            found.push(name.to_string());
        }
        rest = &after[end + 1..];
    }
    found
}

/// Whether the command line starts a launcher that downloads code and runs it: `npx`, `uvx`,
/// `bunx`, `pnpx`, `pipx run`, `yarn dlx`, `pnpm dlx`, `npm exec`, `docker run` (or `podman run`)
/// without an image pinned by digest, or anything asking for `@latest`.
pub(super) fn launches_fetched_code(tokens: &[&str]) -> bool {
    let cleaned: Vec<&str> = tokens
        .iter()
        .map(|token| {
            token.trim_matches(|c| matches!(c, '"' | '\'' | '`' | '(' | ')' | ';' | '{' | '}'))
        })
        .collect();
    cleaned.iter().enumerate().any(|(index, token)| {
        if token.contains("@latest") {
            return true;
        }
        let later = &cleaned[index + 1..];
        let next = later.first().copied();
        match program_name(token).as_str() {
            "npx" | "uvx" | "bunx" | "pnpx" => true,
            "pipx" => next == Some("run"),
            "yarn" | "pnpm" => next == Some("dlx"),
            "npm" => next == Some("exec"),
            "docker" | "podman" => {
                later.contains(&"run") && !later.iter().any(|token| token.contains("@sha256:"))
            }
            _ => false,
        }
    })
}

/// The program a command token names: its last path part, lowercased, without a Windows
/// launcher extension.
fn program_name(token: &str) -> String {
    let base = token
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(token)
        .to_ascii_lowercase();
    for extension in [".cmd", ".exe", ".bat", ".ps1"] {
        if let Some(name) = base.strip_suffix(extension) {
            return name.to_string();
        }
    }
    base
}

/// `value` as JSON with object keys sorted at every level and no insignificant whitespace.
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(object) => {
            let mut keys: Vec<&String> = object.keys().collect();
            keys.sort();
            out.push('{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                write_canonical(&object[key], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}
