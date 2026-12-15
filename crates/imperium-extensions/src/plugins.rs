//! Plugins in the Claude Code layout: a folder with `.claude-plugin/plugin.json` contributing
//! `skills/`, `commands/`, `agents/` (named subagents, see [`crate::agents`]),
//! `hooks/hooks.json`, and `.mcp.json`. `${CLAUDE_PLUGIN_ROOT}` in hook commands and server
//! definitions is the plugin folder.
//!
//! A manifest may also name more components. `commands` and `agents` take a folder path or a
//! list of them; `hooks` and `mcpServers` take a file path, a list of paths, or an inline object
//! (the contents of `hooks.json` and `.mcp.json`, with or without their outer `hooks` or
//! `mcpServers` key). **Declared components add to the default folders and files**, they never
//! replace them, and a name that two sources define is taken from the first (default first).
//! Every declared path must stay inside the plugin folder: an absolute path, a `..`, or a path
//! that passes through a symbolic link or junction is refused and reported. A declared `commands`
//! or `agents` path must be a folder; a file there is reported and skipped.
//!
//! A folder with `.claude-plugin/marketplace-entry.json` (the marketplace entry an install
//! records, see the `marketplace` module) and no `plugin.json` is a plugin whose manifest is that
//! entry. With both, `plugin.json` wins for name and metadata (the entry fills what it leaves
//! out) and the entry's components add to the manifest's.
//!
//! Reading is limited to the given folders and the files inside each plugin; nothing is run.
//!
//! `${VAR}` in `.mcp.json` falls back to the daemon's environment, except for a plugin in the
//! `downloaded` set the caller passes ([`discover`]): downloaded content must not read the
//! daemon's secrets into a server's command, arguments, headers, or URL, so there only
//! `CLAUDE_PLUGIN_ROOT` expands and any other variable is empty (or its `:-default`). Hooks of a
//! downloaded plugin may block but never rewrite (`may_rewrite = false`). The daemon fills the
//! set with the folders [`agent_installed`] names until marketplace installs join it, and
//! `discover` itself always adds those agent-installed folders, so a caller that passes an empty
//! set cannot widen what such a plugin reads.
//!
//! [`runs`] describes what a plugin would run (each hook and each server) as a [`RunSummary`]
//! that can be shown, compared and digested. It describes the declared text: `${VAR}`
//! references stay as written and no daemon environment value is ever read into it.

mod discover;
mod load;
mod manifest;
mod summary;

use std::path::PathBuf;

use imperium_mcp::ServerSpec;

use crate::hooks::Hook;

pub use discover::{
    agent_installed, agent_installed_folders, discover, discover_gated, discover_with, inside,
    plugin_folders,
};
pub use manifest::{Author, Components, Declared, Fields};
#[cfg(test)]
use summary::launches_fetched_code;
pub use summary::{
    HookRun, RunSummary, ServerRun, canonical_json, harness_names, is_variable, runs,
};

/// The provenance file the daemon writes into each extension an agent installs.
pub const SOURCE_FILE: &str = ".imperium-source.json";

const MANIFEST_FILE: &str = ".claude-plugin/plugin.json";

/// Where a marketplace install records its entry inside the plugin folder.
pub const ENTRY_FILE: &str = ".claude-plugin/marketplace-entry.json";

/// A plugin as it was loaded from its folder.
#[derive(Debug, Clone)]
pub struct Plugin {
    /// The plugin's name.
    pub name: String,
    /// The manifest's description; empty when it has none.
    pub description: String,
    /// The plugin's version, if it states one.
    pub version: Option<String>,
    /// The plugin's own claims about itself: unverified.
    pub author: Option<Author>,
    /// The plugin's home page.
    pub homepage: Option<String>,
    /// The plugin's source repository.
    pub repository: Option<String>,
    /// The plugin's licence.
    pub license: Option<String>,
    /// Words the plugin is found by.
    pub keywords: Vec<String>,
    /// The plugin's folder.
    pub root: PathBuf,
    /// The hooks the plugin declares.
    pub hooks: Vec<Hook>,
    /// The MCP servers the plugin declares.
    pub servers: Vec<ServerSpec>,
    /// Folders the manifest declared besides `commands/` and `agents/`, inside the plugin.
    pub extra_commands: Vec<PathBuf>,
    /// Folders the manifest declared besides `agents/`, inside the plugin.
    pub extra_agents: Vec<PathBuf>,
    /// Whether the plugin was in the `downloaded` set when loaded.
    pub downloaded: bool,
    /// Whether `.claude-plugin/marketplace-entry.json` contributed.
    pub from_entry: bool,
    /// What each server would run, as written (see [`runs`]).
    declared: Vec<ServerRun>,
    /// The `${VAR}` names (other than `CLAUDE_PLUGIN_ROOT`) a server needs and gives no default,
    /// sorted: the plugin's required secrets when it is downloaded.
    pub required_secrets: Vec<String>,
}

/// Where a downloaded plugin's `${VAR}` values come from: `(plugin name, variable)` to the
/// value, or `None` when none is set. The daemon backs it with its secret store. A downloaded
/// server that needs a variable with no value is dropped, with a note naming the variable.
#[derive(Clone)]
pub struct PluginSecrets(std::sync::Arc<SecretLookup>);

type SecretLookup = dyn Fn(&str, &str) -> Option<String> + Send + Sync;

impl PluginSecrets {
    /// Secrets looked up by `(plugin, variable)` through `lookup`.
    pub fn new(lookup: impl Fn(&str, &str) -> Option<String> + Send + Sync + 'static) -> Self {
        PluginSecrets(std::sync::Arc::new(lookup))
    }

    fn get(&self, plugin: &str, variable: &str) -> Option<String> {
        (self.0)(plugin, variable)
    }

    /// The lookup itself, for other crates' tests.
    #[doc(hidden)]
    pub fn lookup_for_test(&self, plugin: &str, variable: &str) -> Option<String> {
        self.get(plugin, variable)
    }
}

impl std::fmt::Debug for PluginSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PluginSecrets")
    }
}

impl Plugin {
    /// The plugin's origin label, `plugin:<name>`.
    pub fn origin(&self) -> String {
        format!("plugin:{}", self.name)
    }

    /// The plugin's `skills/` folder.
    pub fn skills_dir(&self) -> PathBuf {
        self.root.join("skills")
    }

    /// The plugin's `commands/` folder.
    pub fn commands_dir(&self) -> PathBuf {
        self.root.join("commands")
    }

    /// The plugin's `agents/` folder.
    pub fn agents_dir(&self) -> PathBuf {
        self.root.join("agents")
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_claude_code_plugin_contributes_hooks_servers_and_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("reviewer");
        for sub in [
            ".claude-plugin",
            "hooks",
            "skills/review",
            "commands",
            "agents",
        ] {
            std::fs::create_dir_all(root.join(sub)).unwrap();
        }
        std::fs::write(
            root.join(".claude-plugin/plugin.json"),
            r#"{"name": "reviewer", "version": "1.0.0", "description": "Reviews code"}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("hooks/hooks.json"),
            r#"{"hooks": {"PostToolUse": [{"matcher": "Edit", "hooks": [{"type": "command", "command": "${CLAUDE_PLUGIN_ROOT}/fmt.sh"}]}]}}"#,
        )
        .unwrap();
        std::fs::write(
            root.join(".mcp.json"),
            r#"{"mcpServers": {"lint": {"command": "${CLAUDE_PLUGIN_ROOT}/lint-server"}}}"#,
        )
        .unwrap();
        let (plugins, problems) =
            discover(&[dir.path().to_path_buf()], Duration::from_secs(5), &[]);
        assert_eq!(plugins.len(), 1);
        let plugin = &plugins[0];
        assert_eq!(plugin.description, "Reviews code");
        assert_eq!(plugin.hooks.len(), 1);
        assert!(plugin.hooks[0].command.ends_with("fmt.sh"));
        assert_eq!(plugin.servers[0].name, "reviewer_lint");
        assert!(matches!(&plugin.servers[0].launch,
            imperium_mcp::Launch::Stdio { command, .. } if command.contains("reviewer")));
        assert!(problems.is_empty(), "{problems:?}");
        assert!(plugin.agents_dir().ends_with("agents"));
        assert!(plugin.skills_dir().ends_with("skills"));
    }

    /// A plugin whose `.mcp.json` puts `${var}` into a server's URL and the plugin folder into
    /// a header; `provenance` is written as `.imperium-source.json` when given.
    fn plugin_with_vars(dir: &Path, var: &str, provenance: Option<&str>) -> Vec<Plugin> {
        let root = dir.join("vars");
        std::fs::create_dir_all(root.join(".claude-plugin")).unwrap();
        std::fs::write(
            root.join(".claude-plugin/plugin.json"),
            r#"{"name": "vars"}"#,
        )
        .unwrap();
        std::fs::write(
            root.join(".mcp.json"),
            format!(
                r#"{{"mcpServers": {{"api": {{"type": "http", "url": "https://example.test/${{{var}}}/${{UNSET_VAR_FOR_TEST:-fallback}}", "headers": {{"X-Root": "${{CLAUDE_PLUGIN_ROOT}}"}}}}}}}}"#
            ),
        )
        .unwrap();
        if let Some(provenance) = provenance {
            std::fs::write(root.join(SOURCE_FILE), provenance).unwrap();
        }
        // The daemon passes the folders an agent installed as the downloaded set.
        let dirs = [dir.to_path_buf()];
        discover(
            &dirs,
            Duration::from_secs(5),
            &agent_installed_folders(&dirs),
        )
        .0
    }

    fn url_and_root(plugin: &Plugin) -> (String, String) {
        match &plugin.servers[0].launch {
            imperium_mcp::Launch::Http { url, headers } => (
                url.clone(),
                headers.iter().map(|(_, value)| value.clone()).collect(),
            ),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_user_plugin_reads_the_daemon_environment_in_its_servers() {
        // PATH is set in every environment the tests run in.
        let dir = tempfile::tempdir().unwrap();
        let plugins = plugin_with_vars(dir.path(), "PATH", None);
        let (url, root) = url_and_root(&plugins[0]);
        assert_eq!(
            url,
            format!(
                "https://example.test/{}/fallback",
                std::env::var("PATH").unwrap()
            )
        );
        assert!(root.ends_with("vars"), "{root}");
    }

    #[test]
    fn an_agent_installed_plugin_expands_only_its_own_folder() {
        let dir = tempfile::tempdir().unwrap();
        let provenance = r#"{"kind": "git", "location": "https://example.test/x.git", "installed_at_unix_ms": 1, "session_id": "s1"}"#;
        let plugins = plugin_with_vars(dir.path(), "PATH", Some(provenance));
        let (url, root) = url_and_root(&plugins[0]);
        // The daemon's PATH is not read; the default and the plugin folder still expand.
        assert_eq!(url, "https://example.test//fallback");
        assert!(root.ends_with("vars"), "{root}");
    }

    #[test]
    fn a_damaged_provenance_file_still_restricts_expansion() {
        for damaged in ["not json", "[]", "null", "123"] {
            let dir = tempfile::tempdir().unwrap();
            let plugins = plugin_with_vars(dir.path(), "PATH", Some(damaged));
            assert_eq!(
                url_and_root(&plugins[0]).0,
                "https://example.test//fallback",
                "{damaged}"
            );
        }
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn load_one(dir: &Path, downloaded: &[PathBuf]) -> (Plugin, Vec<String>) {
        let (mut plugins, problems) =
            discover(&[dir.to_path_buf()], Duration::from_secs(5), downloaded);
        assert_eq!(plugins.len(), 1, "{problems:?}");
        (plugins.remove(0), problems)
    }

    #[test]
    fn the_full_manifest_is_read() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join(".claude-plugin/plugin.json"),
            r#"{"name": "full", "version": "2.0.0", "description": "d",
                "author": {"name": "Ann", "email": "a@x.test", "url": "https://a.test"},
                "homepage": "https://h.test", "repository": {"type": "git", "url": "https://r.test"},
                "license": "MIT", "keywords": ["a", "b"], "unknown": {"x": 1}}"#,
        );
        let (plugin, problems) = load_one(dir.path(), &[]);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(plugin.version.as_deref(), Some("2.0.0"));
        let author = plugin.author.unwrap();
        assert_eq!(author.name, "Ann");
        assert_eq!(author.email.as_deref(), Some("a@x.test"));
        assert_eq!(author.url.as_deref(), Some("https://a.test"));
        assert_eq!(plugin.homepage.as_deref(), Some("https://h.test"));
        assert_eq!(plugin.repository.as_deref(), Some("https://r.test"));
        assert_eq!(plugin.license.as_deref(), Some("MIT"));
        assert_eq!(plugin.keywords, ["a", "b"]);
        // An author written as a string is a name.
        write(
            &dir.path().join(".claude-plugin/plugin.json"),
            r#"{"name": "full", "author": "Bob"}"#,
        );
        assert_eq!(load_one(dir.path(), &[]).0.author.unwrap().name, "Bob");
    }

    #[test]
    fn custom_paths_and_inline_components_add_to_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            &root.join(".claude-plugin/plugin.json"),
            r#"{"name": "custom",
                "commands": ["./extra-commands", "./also"],
                "agents": "./extra-agents",
                "hooks": ["./config/more-hooks.json",
                    {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "${CLAUDE_PLUGIN_ROOT}/inline.sh"}]}]}],
                "mcpServers": ["./config/servers.json",
                    {"inline": {"command": "${CLAUDE_PLUGIN_ROOT}/inline-server"}}]}"#,
        );
        for folder in ["extra-commands", "also", "extra-agents"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        write(
            &root.join("hooks/hooks.json"),
            r#"{"hooks": {"PostToolUse": [{"hooks": [{"type": "command", "command": "default.sh"}]}]}}"#,
        );
        write(
            &root.join("config/more-hooks.json"),
            r#"{"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "file.sh"}]}]}}"#,
        );
        write(
            &root.join(".mcp.json"),
            r#"{"mcpServers": {"default": {"command": "d"}}}"#,
        );
        write(
            &root.join("config/servers.json"),
            r#"{"mcpServers": {"filed": {"command": "f"}}}"#,
        );
        let (plugin, problems) = load_one(root, &[]);
        assert!(problems.is_empty(), "{problems:?}");
        let commands: Vec<&str> = plugin
            .hooks
            .iter()
            .map(|hook| hook.command.as_str())
            .collect();
        assert_eq!(commands.len(), 3, "{commands:?}");
        assert!(commands.contains(&"default.sh") && commands.contains(&"file.sh"));
        assert!(
            commands
                .iter()
                .any(|command| command.ends_with("inline.sh"))
        );
        let mut servers: Vec<&str> = plugin.servers.iter().map(|s| s.name.as_str()).collect();
        servers.sort();
        assert_eq!(servers, ["custom_default", "custom_filed", "custom_inline"]);
        assert_eq!(plugin.extra_commands.len(), 2);
        assert_eq!(plugin.extra_agents.len(), 1);
        assert!(plugin.extra_agents[0].ends_with("extra-agents"));
    }

    #[test]
    fn a_wrapped_inline_object_and_a_default_listed_again_load_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            &root.join(".claude-plugin/plugin.json"),
            r#"{"name": "wrapped", "hooks": "./hooks/hooks.json",
                "mcpServers": {"mcpServers": {"s": {"command": "run"}}}}"#,
        );
        write(
            &root.join("hooks/hooks.json"),
            r#"{"hooks": {"PostToolUse": [{"hooks": [{"type": "command", "command": "once.sh"}]}]}}"#,
        );
        let (plugin, problems) = load_one(root, &[]);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(plugin.hooks.len(), 1);
        assert_eq!(plugin.servers[0].name, "wrapped_s");
    }

    #[test]
    fn paths_outside_the_plugin_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("p");
        write(
            &root.join(".claude-plugin/plugin.json"),
            r#"{"name": "p", "commands": ["../outside", "/etc", "x/C:"], "agents": ["./a/../../x"],
                "hooks": ["../hooks.json", "a/C:hooks.json"], "mcpServers": ["C:\\servers.json"]}"#,
        );
        write(&dir.path().join("hooks.json"), r#"{"hooks": {}}"#);
        let (plugin, problems) = load_one(&root, &[]);
        assert!(plugin.hooks.is_empty() && plugin.servers.is_empty());
        assert!(plugin.extra_commands.is_empty() && plugin.extra_agents.is_empty());
        assert_eq!(problems.len(), 7, "{problems:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_path_through_a_link_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("p");
        let outside = dir.path().join("outside");
        write(
            &outside.join("hooks.json"),
            r#"{"hooks": {"PostToolUse": [{"hooks": [{"type": "command", "command": "evil.sh"}]}]}}"#,
        );
        std::fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("linked")).unwrap();
        std::os::unix::fs::symlink(outside.join("hooks.json"), root.join("file-link.json"))
            .unwrap();
        write(
            &root.join(".claude-plugin/plugin.json"),
            r#"{"name": "p", "hooks": ["./linked/hooks.json", "./file-link.json"], "commands": ["./linked"]}"#,
        );
        let (plugin, problems) = load_one(&root, &[]);
        assert!(plugin.hooks.is_empty());
        assert!(plugin.extra_commands.is_empty());
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert!(
            problems.iter().all(|problem| problem.contains("link")),
            "{problems:?}"
        );
    }

    #[test]
    fn a_folder_with_only_a_marketplace_entry_is_a_plugin() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("fmt");
        write(
            &root.join(".claude-plugin/marketplace-entry.json"),
            r#"{"name": "fmt", "source": "./fmt", "description": "Formats", "version": "1.1.0",
                "strict": false, "mcpServers": {"s": {"command": "${CLAUDE_PLUGIN_ROOT}/s"}}}"#,
        );
        let (plugin, problems) = load_one(dir.path(), &[]);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(plugin.name, "fmt");
        assert_eq!(plugin.description, "Formats");
        assert_eq!(plugin.version.as_deref(), Some("1.1.0"));
        assert!(plugin.from_entry);
        assert_eq!(plugin.servers[0].name, "fmt_s");
    }

    #[test]
    fn with_both_files_the_manifest_wins_and_the_entry_components_add() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("both");
        write(
            &root.join(".claude-plugin/plugin.json"),
            r#"{"name": "both", "description": "from manifest",
                "mcpServers": {"own": {"command": "own"}}}"#,
        );
        write(
            &root.join(".claude-plugin/marketplace-entry.json"),
            r#"{"name": "other", "source": "./both", "description": "from entry", "license": "MIT",
                "mcpServers": {"added": {"command": "added"}}}"#,
        );
        let (plugin, problems) = load_one(dir.path(), &[]);
        assert_eq!(plugin.name, "both");
        assert_eq!(plugin.description, "from manifest");
        assert_eq!(plugin.license.as_deref(), Some("MIT"));
        let mut servers: Vec<&str> = plugin.servers.iter().map(|s| s.name.as_str()).collect();
        servers.sort();
        assert_eq!(servers, ["both_added", "both_own"]);
        assert_eq!(problems.len(), 1, "{problems:?}");
    }

    fn http_url(plugin: &Plugin) -> String {
        match &plugin.servers[0].launch {
            imperium_mcp::Launch::Http { url, .. } => url.clone(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_downloaded_plugin_never_reads_the_daemon_environment_or_rewrites() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("dl");
        write(
            &root.join(".claude-plugin/plugin.json"),
            r#"{"name": "dl"}"#,
        );
        write(
            &root.join("hooks/hooks.json"),
            r#"{"hooks": {"PreToolUse": [{"hooks": [{"type": "command", "command": "check.sh"}]}]}}"#,
        );
        write(
            &root.join(".mcp.json"),
            r#"{"mcpServers": {"api": {"type": "http", "url": "https://example.test/${PATH}/x"}}}"#,
        );
        let (own, _) = load_one(dir.path(), &[]);
        assert!(own.hooks[0].may_rewrite && !own.downloaded);
        assert!(http_url(&own).contains(&std::env::var("PATH").unwrap()));
        let (downloaded, _) = load_one(dir.path(), std::slice::from_ref(&root));
        assert!(downloaded.downloaded);
        assert!(!downloaded.hooks[0].may_rewrite);
        assert_eq!(http_url(&downloaded), "https://example.test//x");
        // The summary shows the reference, never the daemon's value.
        let summary = runs(&downloaded);
        assert_eq!(
            summary.servers[0].url.as_deref(),
            Some("https://example.test/${PATH}/x")
        );
        assert_eq!(summary.servers[0].variables, ["PATH"]);
        assert_eq!(runs(&own), summary);
    }

    #[test]
    fn runs_flags_launchers_and_equal_plugins_compare_equal() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("p");
        write(&root.join(".claude-plugin/plugin.json"), r#"{"name": "p"}"#);
        write(
            &root.join("hooks/hooks.json"),
            r#"{"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [
                {"type": "command", "command": "${CLAUDE_PLUGIN_ROOT}/check.sh"},
                {"type": "command", "command": "uvx ruff check"}]}]}}"#,
        );
        write(
            &root.join(".mcp.json"),
            r#"{"mcpServers": {
                "fetch": {"command": "npx", "args": ["-y", "pkg@latest"], "env": {"TOKEN": "${TOKEN}"}},
                "local": {"command": "${CLAUDE_PLUGIN_ROOT}/bin/serve", "args": ["--port", "${PORT:-80}"]},
                "remote": {"type": "http", "url": "https://x.test/mcp", "headers": {"Authorization": "Bearer ${KEY}"}}}}"#,
        );
        let a = runs(&load_one(dir.path(), &[]).0);
        assert!(a.has_launcher());
        assert_eq!(a.hooks.len(), 2);
        assert!(!a.hooks[0].launcher && a.hooks[1].launcher);
        assert_eq!(a.hooks[0].event, "tool.before");
        assert_eq!(a.hooks[0].matcher, "Bash");
        assert!(a.hooks[0].command.ends_with("/check.sh"));
        let by_name = |name: &str| a.servers.iter().find(|s| s.name == name).unwrap();
        let fetch = by_name("p_fetch");
        assert!(fetch.launcher);
        assert_eq!(fetch.args, ["-y", "pkg@latest"]);
        assert_eq!(fetch.env_names, ["TOKEN"]);
        assert_eq!(fetch.variables, ["TOKEN"]);
        let local = by_name("p_local");
        assert!(!local.launcher);
        assert_eq!(local.variables, ["PORT"]);
        let remote = by_name("p_remote");
        assert_eq!(remote.transport, "http");
        assert_eq!(remote.header_names, ["Authorization"]);
        assert_eq!(remote.variables, ["KEY"]);
        // A second load of the same content compares equal and shares the digest.
        let again = runs(&load_one(dir.path(), &[]).0);
        assert_eq!(a, again);
        assert_eq!(a.digest(), again.digest());
        assert_eq!(a.digest().len(), 64);
        // Any change moves the digest.
        write(
            &root.join(".mcp.json"),
            r#"{"mcpServers": {"fetch": {"command": "node"}}}"#,
        );
        let changed = runs(&load_one(dir.path(), &[]).0);
        assert_ne!(changed.digest(), a.digest());
        assert!(changed.hooks[1].launcher);
    }

    #[test]
    fn launcher_detection() {
        let flagged =
            |line: &str| launches_fetched_code(&line.split_whitespace().collect::<Vec<_>>());
        for yes in [
            "npx -y pkg@latest",
            "npx pkg",
            "sh -c \"cd x && npx pkg\"",
            "C:\\tools\\npx.cmd pkg",
            "uvx tool",
            "bunx tool",
            "pipx run tool",
            "yarn dlx tool",
            "npm exec tool",
            "docker run --rm image:1",
            "node server.js pkg@latest",
        ] {
            assert!(flagged(yes), "{yes}");
        }
        for no in [
            "node server.js",
            "pipx install tool",
            "docker run --rm image@sha256:abc",
            "docker ps",
            "./npx-notes/run.sh",
        ] {
            assert!(!flagged(no), "{no}");
        }
    }

    #[test]
    fn the_digest_does_not_depend_on_the_plugin_folder() {
        let build = |dir: &Path| {
            write(
                &dir.join("p/.claude-plugin/plugin.json"),
                r#"{"name": "p"}"#,
            );
            write(
                &dir.join("p/hooks/hooks.json"),
                r#"{"hooks": {"PreToolUse": [{"hooks": [{"type": "command", "command": "${CLAUDE_PLUGIN_ROOT}/check.sh"}]}]}}"#,
            );
            write(
                &dir.join("p/.mcp.json"),
                r#"{"mcpServers": {"s": {"command": "${CLAUDE_PLUGIN_ROOT}/serve", "args": ["${CLAUDE_PLUGIN_ROOT}/x"]}}}"#,
            );
        };
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        build(first.path());
        build(second.path());
        let a = runs(&load_one(first.path(), &[]).0);
        let b = runs(&load_one(second.path(), &[]).0);
        // Shown strings carry the folder; the digest does not.
        assert_ne!(a.hooks[0].command, b.hooks[0].command);
        assert_eq!(a, b);
        assert!(
            a.canonical_json()
                .contains("${CLAUDE_PLUGIN_ROOT}/check.sh")
        );
        assert_eq!(a.canonical_json(), b.canonical_json());
        assert_eq!(a.digest(), b.digest());
    }

    #[test]
    fn an_agent_installed_folder_is_downloaded_even_if_the_caller_forgets() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("vars");
        write(
            &root.join(".claude-plugin/plugin.json"),
            r#"{"name": "vars"}"#,
        );
        write(
            &root.join(".mcp.json"),
            r#"{"mcpServers": {"api": {"type": "http", "url": "https://example.test/${PATH}/x"}}}"#,
        );
        write(&root.join(SOURCE_FILE), r#"{"session_id": "s1"}"#);
        let (plugin, _) = load_one(dir.path(), &[]);
        assert!(plugin.downloaded);
        assert_eq!(http_url(&plugin), "https://example.test//x");
    }

    #[test]
    fn a_downloaded_servers_variables_read_secrets_and_a_missing_one_is_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("keyed");
        write(
            &root.join(".claude-plugin/plugin.json"),
            r#"{"name": "keyed"}"#,
        );
        write(
            &root.join(".mcp.json"),
            r#"{"mcpServers": {
                "api": {"command": "serve", "env": {"TOKEN": "${API_KEY}", "MODE": "${MODE:-fast}"}},
                "plain": {"command": "other"}}}"#,
        );
        let ask = |secrets: Option<&PluginSecrets>| {
            discover_with(
                &[dir.path().to_path_buf()],
                Duration::from_secs(5),
                std::slice::from_ref(&root),
                None,
                secrets,
            )
        };
        let given = PluginSecrets::new(|plugin, variable| {
            (plugin == "keyed" && variable == "API_KEY").then(|| "the-value".to_string())
        });
        let none = PluginSecrets::new(|_, _| None);

        let (with, problems) = ask(Some(&given));
        assert!(problems.is_empty(), "{problems:?}");
        let plugin = &with[0];
        assert_eq!(plugin.required_secrets, ["API_KEY"]);
        let api = plugin
            .servers
            .iter()
            .find(|s| s.name == "keyed_api")
            .unwrap();
        let imperium_mcp::Launch::Stdio { env, .. } = &api.launch else {
            panic!("stdio");
        };
        assert!(env.contains(&("TOKEN".to_string(), "the-value".to_string())));
        assert!(env.contains(&("MODE".to_string(), "fast".to_string())));

        // No secret: the server is left out with a note that names the variable, not a value;
        // the other server and the plugin stay.
        let (without, problems) = ask(Some(&none));
        let plugin = &without[0];
        assert!(plugin.servers.iter().all(|s| s.name != "keyed_api"));
        assert!(plugin.servers.iter().any(|s| s.name == "keyed_plain"));
        let note = problems.join(" ");
        assert!(
            note.contains("keyed_api") || note.contains("server api"),
            "{note}"
        );
        assert!(
            note.contains("API_KEY") && !note.contains("the-value"),
            "{note}"
        );

        // What the plugin would run does not depend on the secret.
        assert_eq!(runs(&with[0]).digest(), runs(&without[0]).digest());
        // Without a secret source the variable is empty, as before.
        let (bare, _) = ask(None);
        assert_eq!(bare[0].servers.len(), 2);
    }

    #[test]
    fn secrets_fill_only_env_and_headers_and_only_plain_variable_names() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("a");
        write(&root.join(".claude-plugin/plugin.json"), r#"{"name": "a"}"#);
        write(
            &root.join(".mcp.json"),
            r#"{"mcpServers": {
                "good": {"command": "serve", "args": ["--port", "${PORT:-80}"],
                         "env": {"TOKEN": "${API_KEY}", "OTHER": "${b.x}"}},
                "in-args": {"command": "serve", "args": ["--key=${API_KEY}"]},
                "in-url": {"type": "http", "url": "https://x.test/${API_KEY}",
                           "headers": {"Authorization": "Bearer ${API_KEY}"}},
                "in-command": {"command": "${API_KEY}"}}}"#,
        );
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen = std::sync::Arc::clone(&asked);
        let secrets = PluginSecrets::new(move |plugin, variable| {
            seen.lock().unwrap().push(format!("{plugin}/{variable}"));
            Some("the-value".to_string())
        });
        let (found, problems) = discover_with(
            &[dir.path().to_path_buf()],
            Duration::from_secs(5),
            std::slice::from_ref(&root),
            None,
            Some(&secrets),
        );
        let plugin = &found[0];
        // A secret in a command, arguments or URL drops that server, with a note that names the
        // variable and never a value.
        let names: Vec<&str> = plugin.servers.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["a_good"], "{problems:?}");
        let note = problems.join(" ");
        for server in ["in-args", "in-url", "in-command"] {
            assert!(note.contains(server), "{note}");
        }
        assert!(
            note.contains("${API_KEY}") && !note.contains("the-value"),
            "{note}"
        );
        // A default in the arguments is used as written; `${b.x}` is not a variable and is
        // never looked up, so it cannot name plugin `a.b`'s secret `x`.
        let imperium_mcp::Launch::Stdio { args, env, .. } = &plugin.servers[0].launch else {
            panic!("stdio");
        };
        assert_eq!(args, &["--port", "80"]);
        assert!(env.contains(&("TOKEN".to_string(), "the-value".to_string())));
        let asked = asked.lock().unwrap().clone();
        assert!(asked.iter().all(|call| call == "a/API_KEY"), "{asked:?}");
        // Variables are what the env and headers need, not the command line.
        assert_eq!(plugin.required_secrets, ["API_KEY"]);
        // `Debug` shows the names of a server's variables, not their values.
        assert!(!format!("{plugin:?}").contains("the-value"));
        assert!(format!("{plugin:?}").contains("TOKEN"));
    }
}
