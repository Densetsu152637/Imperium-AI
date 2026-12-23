//! Agent extensions: skills, hooks, slash commands, and plugins in the Claude Code layout.
//!
//! Skills and plugins load lazily: an agent starts with an index of each one's name and
//! description, and loads a skill's instructions (`load_skill`) or starts a plugin's MCP servers
//! (`activate_plugin`) when it first needs them. Hooks are not lazy: a `tool.before` or
//! `prompt.submit` hook may be a security check, so every hook is active from the start (they
//! cost no context and run nothing until their event).

#![warn(unreachable_pub, missing_docs)]

pub mod activation;
pub mod agents;
pub mod commands;
pub mod hooks;
pub mod marketplace;
pub mod plugins;
pub mod skills;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub use activation::{Activation, LazyPlugin, PluginTools};
pub use agents::{
    AgentDef, AgentFolder, BUILTIN_ORIGIN, MAX_HARNESS_SETTING_BYTES, builtin_profiles,
};
pub use commands::SlashCommand;
pub use hooks::{ConfiguredHook, Hook, HookEvent, Hooks, Rewriting, Verdict};
pub use skills::{Skill, SkillSource};

/// Where a session's extensions come from.
#[derive(Debug, Clone)]
pub struct Sources {
    /// The user's configuration folder: `skills/`, `commands/`, and `plugins/` inside it.
    pub config_dir: PathBuf,
    /// The project folder.
    pub project_dir: PathBuf,
    /// More plugin folders (each a plugin, or a folder of plugins). These may include folders an
    /// environment's configuration added, so a plugin found only here is not the user's own.
    pub plugin_dirs: Vec<PathBuf>,
    /// The plugin folders from the user's own settings (a subset of `plugin_dirs`, not what an
    /// environment's configuration merged in). Only plugins under these or under
    /// `<config_dir>/plugins` may rewrite tool calls and prompts with their hooks; a plugin from
    /// any other folder may still block.
    pub user_plugin_dirs: Vec<PathBuf>,
    /// Plugins, by name, that are found but not loaded.
    pub disabled_plugins: Vec<String>,
    /// `[[hooks]]` from the user's configuration.
    pub hooks: Vec<ConfiguredHook>,
    /// How long a plugin's MCP server may take to answer a request.
    pub server_timeout: Duration,
    /// Load skills and plugins on first use; off, everything loads up front.
    pub lazy: bool,
    /// Skills and plugins, by name, that load up front anyway.
    pub eager: Vec<String>,
    /// Plugin folders whose content was downloaded rather than written by the user: such a
    /// plugin never expands the daemon's `${VAR}` and its hooks never rewrite. Folders are
    /// matched as the plugin directories name them (or by canonical path). Until marketplace
    /// installs fill it, the daemon passes the folders an agent installed
    /// ([`plugins::agent_installed`]).
    pub downloaded: Vec<PathBuf>,
    /// The daemon's load-time gate: when `Some`, a plugin folder under `<config_dir>/plugins`
    /// loads only if it is listed (as the plugin directories name it, or by canonical path), and
    /// is otherwise dropped whole (skills, commands, agents, hooks and servers), whatever
    /// `disabled_plugins` says; a folder that appears after the list was made is not loaded.
    /// Folders of `plugin_dirs` outside `<config_dir>/plugins` are not affected. `None` gates
    /// nothing.
    pub allowed: Option<Vec<PathBuf>>,
    /// The daemon's gate for the skills in `<config_dir>/skills` that an agent installed.
    pub skill_gate: SkillGate,
}

/// Which skill folders of `<config_dir>/skills` the daemon's gate keeps out or ranks last: the
/// ones an agent installed. A skill there that is in neither list is the user's own.
#[derive(Debug, Clone, Default)]
pub struct SkillGate {
    /// Skill folders an agent installed that the user has not approved: not loaded at all.
    pub withheld: Vec<PathBuf>,
    /// Skill folders an agent installed and the user approved: loaded after every project and
    /// plugin skill (origin `agent`), so one never shadows a skill of the same name from those
    /// or from the user.
    pub agent: Vec<PathBuf>,
}

/// Everything extensions contribute to a session.
#[derive(Debug, Clone, Default)]
pub struct Extensions {
    /// The skills found, after precedence.
    pub skills: Vec<Skill>,
    /// The hooks to run, from the user's configuration and from plugins.
    pub hooks: Hooks,
    /// The slash commands found.
    pub commands: Vec<SlashCommand>,
    /// Named subagents, by name, after precedence (see [`agents`]).
    pub agents: Vec<AgentDef>,
    /// Plugins with MCP servers, which start when activated.
    pub plugins: Arc<PluginTools>,
    /// Every plugin the user has, loaded or not. [`load`] lists the loaded and the turned-off
    /// ones; the daemon adds those its load-time gate withheld.
    pub installed: Vec<InstalledPlugin>,
    /// Problems worth telling the user about.
    pub notices: Vec<String>,
}

/// What a session can be told of an installed plugin, whether or not it was loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledPlugin {
    /// The plugin's name.
    pub name: String,
    /// The manifest's description; empty when it has none.
    pub description: String,
    /// `user`, or `project` for a plugin of a folder only an environment's configuration added.
    pub origin: &'static str,
    /// Not turned off in the settings the session was made with.
    pub enabled: bool,
    /// Whether the load-time gate kept it out, whatever `enabled` says.
    pub withheld: bool,
    /// Whether it ships Ratio packages (`harnesses/`).
    pub has_harnesses: bool,
}

impl InstalledPlugin {
    /// `plugin` as it stands in a session that has `disabled` turned off.
    pub fn new(
        plugin: &plugins::Plugin,
        origin: &'static str,
        disabled: &[String],
        withheld: bool,
    ) -> Self {
        InstalledPlugin {
            name: plugin.name.clone(),
            description: plugin.description.clone(),
            origin,
            enabled: !disabled.contains(&plugin.name),
            withheld,
            has_harnesses: !plugins::harness_names(&plugin.root).is_empty(),
        }
    }
}

/// One line of the index for a plugin loaded on use: its name, description and servers.
fn plugin_index_line(plugin: &LazyPlugin) -> String {
    let servers = plugin
        .servers
        .iter()
        .map(|server| server.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let description = if plugin.description.is_empty() {
        "no description"
    } else {
        &plugin.description
    };
    format!("- {}: {description} (servers: {servers})\n", plugin.name)
}

impl Extensions {
    /// The index for an agent's instructions: one line per skill and plugin loaded on use,
    /// with how to load it. `None` when there is nothing to load.
    pub fn index(&self) -> Option<String> {
        let skills = skills::index_lines(&self.skills);
        let plugins: Vec<&LazyPlugin> = self
            .plugins
            .plugins()
            .iter()
            .filter(|plugin| !plugin.eager)
            .collect();
        if skills.is_empty() && plugins.is_empty() {
            return None;
        }
        let skills_part = (!skills.is_empty()).then(|| {
            format!(
                "Skills are packaged instructions for particular tasks; only their names and \
                 descriptions are listed here. When a task matches a skill, call load_skill \
                 with its name before starting, and follow it.\n{skills}"
            )
        });
        let plugins_part = (!plugins.is_empty()).then(|| {
            let lines: String = plugins
                .iter()
                .map(|plugin| plugin_index_line(plugin))
                .collect();
            format!(
                "Plugins with tools that are not loaded yet. When a task needs one, call \
                 activate_plugin with its name; its tools are offered from then on.\n{lines}"
            )
        });
        // A blank line between the two parts.
        let text = [skills_part, plugins_part]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n");
        Some(text)
    }

    /// The root agent's index of named subagents: one line each, with how to delegate to one.
    /// `None` when there are none.
    pub fn agents_index(&self) -> Option<String> {
        if self.agents.is_empty() {
            return None;
        }
        Some(format!(
            "Named agents are subagents defined by files, each with its own instructions and \
             tools. To delegate a task to one, call spawn_agent with its name as agent; its \
             description says when to use it.\n{}",
            agents::index_lines(&self.agents)
        ))
    }

    /// The named subagent called `name`: a full name (`doctrine:critic`) or a bare name that no
    /// other agent shares in full; a user's `critic` therefore wins the bare name and leaves
    /// `doctrine:critic` reachable by its full name (see [`agents::find`]).
    pub fn agent(&self, name: &str) -> Option<&AgentDef> {
        agents::find(&self.agents, name)
    }

    /// Adds the agents of `folders` (workflow packs' `agents/`, namespaced by each pack's
    /// prefix) at the lowest precedence: an agent the user, a plugin or a project defines under
    /// the same full name replaces one of a pack. Problems go to `notices`.
    /// Each pack agent starts with the skills its file lists, loaded with `load_skill` (the
    /// pack's skill loader).
    pub fn add_pack_agents(
        &mut self,
        folders: &[AgentFolder],
        load_skill: &dyn Fn(&str) -> Result<String, String>,
    ) {
        self.add_filtered_pack_agents(folders, load_skill, &|_, text| Ok(text.to_string()));
    }

    /// Adds pack agents after filtering each definition at its original path.
    pub fn add_filtered_pack_agents(
        &mut self,
        folders: &[AgentFolder],
        load_skill: &dyn Fn(&str) -> Result<String, String>,
        filter: &agents::AgentFilter<'_>,
    ) {
        let (found, mut notices) = agents::discover_with(folders, filter);
        self.notices.append(&mut notices);
        let mut merged = found;
        for agent in &mut merged {
            self.notices.append(&mut agent.preload_skills(load_skill));
        }
        // A pack's agent yields to an existing one of the same full name.
        let existing = std::mem::take(&mut self.agents);
        merged.retain(|pack| {
            let full = pack.full_name();
            !existing.iter().any(|agent| agent.full_name() == full)
        });
        merged.extend(existing);
        merged.sort_by_key(AgentDef::full_name);
        self.agents = merged;
    }

    /// The skills of the plugin folders in `dirs` (each a plugin, or a folder of plugins) and
    /// nothing else of them: no hooks, commands, agents or servers, and none of the user's or a
    /// project's skills. What an evaluation run's `--plugin-dir` gives its session, so a run
    /// that invokes a plugin's skill is the same on every machine. Problems are in `notices`.
    pub fn plugin_skills(dirs: &[PathBuf]) -> Extensions {
        let (plugins, mut notices) = plugins::discover(dirs, Duration::from_secs(5), &[]);
        let sources: Vec<SkillSource> = plugins
            .iter()
            .map(|plugin| SkillSource::new(plugin.skills_dir(), plugin.origin()))
            .collect();
        let (skills, problems) = skills::discover_sources(&sources, &[], &[]);
        notices.extend(problems);
        Extensions {
            skills,
            notices,
            ..Extensions::default()
        }
    }
}

/// Loads skills, commands, hooks, and plugins. Skills and commands come from the user's
/// folders, then the project's (`.imperium/` and Claude Code's `.claude/`), then plugins; the
/// first of a name wins. Hooks come only from the user's configuration and installed plugins,
/// never from the project, since a repository's hooks would run commands on open. Only skills'
/// front matter is read and no plugin server is started here.
pub fn load(sources: &Sources) -> Extensions {
    load_with(sources, &|_| true)
}

/// [`load`], keeping the hooks only of the plugins `hooks_allowed` says yes to (a persistent
/// agent's permission profile may refuse a plugin; its skills and commands are only text, but a
/// hook runs a command).
pub fn load_with(sources: &Sources, hooks_allowed: &dyn Fn(&str) -> bool) -> Extensions {
    load_trusting(sources, hooks_allowed, false)
}

/// [`load_with`], reading the project's agent files (`.claude/agents`, `.imperium/agents`) only
/// when `project_trusted`: they are repository content that would shape what a subagent is told
/// and may use, so an untrusted project's are reported, not loaded. Skills and commands of a
/// project are loaded either way (they are text an agent chooses to load or the user types).
pub fn load_trusting(
    sources: &Sources,
    hooks_allowed: &dyn Fn(&str) -> bool,
    project_trusted: bool,
) -> Extensions {
    load_with_secrets(sources, hooks_allowed, project_trusted, None)
}

/// [`load_trusting`] where a downloaded plugin's `${VAR}` reads `secrets` (see
/// [`plugins::PluginSecrets`]).
pub fn load_with_secrets(
    sources: &Sources,
    hooks_allowed: &dyn Fn(&str) -> bool,
    project_trusted: bool,
    secrets: Option<&plugins::PluginSecrets>,
) -> Extensions {
    let (plugins, installed, mut notices) = load_plugins(sources, secrets);
    let eager = |name: &str| !sources.lazy || sources.eager.iter().any(|eager| eager == name);

    let project = &sources.project_dir;
    let (mut skill_dirs, mut command_dirs) = user_and_project_dirs(sources, &mut notices);
    let mut hooks = configured_hooks(sources, &mut notices);
    // Lowest precedence first: plugins (added below), the user's, the project's.
    let mut agent_folders = Vec::new();
    let mut lazy_plugins = Vec::new();
    for plugin in plugins {
        agent_folders.push(AgentFolder::new(plugin.agents_dir(), plugin.origin()));
        for dir in &plugin.extra_agents {
            agent_folders.push(AgentFolder::new(dir.clone(), plugin.origin()));
        }
        skill_dirs.push(skills::SkillSource::new(
            plugin.skills_dir(),
            plugin.origin(),
        ));
        for dir in
            std::iter::once(plugin.commands_dir()).chain(plugin.extra_commands.iter().cloned())
        {
            command_dirs.push((dir, plugin.origin(), Some(plugin.name.clone())));
        }
        // Hooks are active from the start: see the module documentation.
        if hooks_allowed(&plugin.name) {
            hooks.extend(plugin.hooks);
        }
        if !plugin.servers.is_empty() {
            lazy_plugins.push(LazyPlugin {
                eager: eager(&plugin.name),
                name: plugin.name,
                description: plugin.description,
                servers: plugin.servers,
            });
        }
    }
    let (mut skills, mut skill_problems) = skills::discover_sources(
        &skill_dirs,
        &sources.skill_gate.withheld,
        &sources.skill_gate.agent,
    );
    mark_eager(&mut skills, eager);
    notices.append(&mut skill_problems);
    agent_folders.push(AgentFolder::new(sources.config_dir.join("agents"), "user"));
    let (project_agent_folders, agent_folder_notices) =
        project_agent_folders(project, project_trusted);
    agent_folders.extend(project_agent_folders);
    notices.extend(agent_folder_notices);
    let (agents, mut agent_notices) = agents::discover(&agent_folders);
    notices.append(&mut agent_notices);
    Extensions {
        skills,
        agents,
        hooks: Hooks::new(hooks),
        commands: commands::discover(&command_dirs),
        plugins: Arc::new(PluginTools::new(lazy_plugins)),
        installed,
        notices,
    }
}

/// A `commands/` folder to read, where it came from, and the namespace of its commands.
type CommandDir = (PathBuf, String, Option<String>);

/// The plugins found in the plugin folders that are not disabled, with their hooks and
/// environments set to what their folder allows; all that were found, the disabled ones included;
/// and what to tell the user about them.
fn load_plugins(
    sources: &Sources,
    secrets: Option<&plugins::PluginSecrets>,
) -> (Vec<plugins::Plugin>, Vec<InstalledPlugin>, Vec<String>) {
    let mut plugin_dirs = vec![sources.config_dir.join("plugins")];
    plugin_dirs.extend(sources.plugin_dirs.iter().cloned());
    let (mut plugins, notices) = plugins::discover_with(
        &plugin_dirs,
        sources.server_timeout,
        &sources.downloaded,
        sources
            .allowed
            .as_deref()
            .map(|allowed| (sources.config_dir.join("plugins"), allowed)),
        secrets,
    );
    let user_roots = user_plugin_roots(sources);
    let installed = plugins
        .iter()
        .map(|plugin| {
            let origin = if is_under(plugin, &user_roots) {
                "user"
            } else {
                "project"
            };
            InstalledPlugin::new(plugin, origin, &sources.disabled_plugins, false)
        })
        .collect();
    plugins.retain(|plugin| !sources.disabled_plugins.contains(&plugin.name));
    restrict_foreign_hooks(&mut plugins, &user_roots);
    confine_plugin_environments(&mut plugins, sources);
    (plugins, installed, notices)
}

/// The folders whose plugins are the user's own, resolved.
fn user_plugin_roots(sources: &Sources) -> Vec<PathBuf> {
    std::iter::once(sources.config_dir.join("plugins"))
        .chain(sources.user_plugin_dirs.iter().cloned())
        .filter_map(|dir| dir.canonicalize().ok())
        .collect()
}

/// Whether the plugin's folder, resolved, is in one of `roots`.
fn is_under(plugin: &plugins::Plugin, roots: &[PathBuf]) -> bool {
    plugin
        .root
        .canonicalize()
        .is_ok_and(|root| roots.iter().any(|dir| root.starts_with(dir)))
}

/// The user's skill and command folders, then the project's.
fn user_and_project_dirs(
    sources: &Sources,
    notices: &mut Vec<String>,
) -> (Vec<skills::SkillSource>, Vec<CommandDir>) {
    let project = &sources.project_dir;
    let (project_skill_dirs, skill_folder_notices) =
        project_folders(project, [".imperium/skills", ".claude/skills"]);
    notices.extend(skill_folder_notices);
    let mut skill_dirs = vec![skills::SkillSource::new(
        sources.config_dir.join("skills"),
        "user".to_string(),
    )];
    skill_dirs.extend(
        project_skill_dirs
            .into_iter()
            .map(|dir| skills::SkillSource::new(dir, "project".to_string())),
    );
    let (project_command_dirs, command_folder_notices) =
        project_folders(project, [".imperium/commands", ".claude/commands"]);
    notices.extend(command_folder_notices);
    let mut command_dirs = vec![(
        sources.config_dir.join("commands"),
        "user".to_string(),
        None,
    )];
    command_dirs.extend(
        project_command_dirs
            .into_iter()
            .map(|dir| (dir, "project".to_string(), None)),
    );
    (skill_dirs, command_dirs)
}

/// The hooks of the user's configuration; one that is not valid is reported and left out.
fn configured_hooks(sources: &Sources, notices: &mut Vec<String>) -> Vec<Hook> {
    let mut hooks = Vec::new();
    for hook in sources.hooks.iter().cloned() {
        match hook.into_hook("user config") {
            Ok(hook) => hooks.push(hook),
            Err(error) => notices.push(format!("[[hooks]]: {error}")),
        }
    }
    hooks
}

/// Marks the skills that load up front. A namespaced skill matches by its full name, or by its
/// bare name only while no other skill has it, so an eager name never pulls in a same-named
/// skill of another plugin.
fn mark_eager(skills: &mut [Skill], eager: impl Fn(&str) -> bool) {
    let bare_counts: Vec<usize> = skills
        .iter()
        .map(|skill| {
            skills
                .iter()
                .filter(|other| other.name == skill.name)
                .count()
        })
        .collect();
    for (skill, count) in skills.iter_mut().zip(bare_counts) {
        skill.eager = eager(&skill.full_name())
            || (eager(&skill.name) && (skill.prefix.is_none() || count == 1));
    }
}

/// A project's skills or commands folders named by `shown`, with a notice for each that is
/// reached through a symbolic link and so is not loaded. A repository can point such a folder
/// anywhere on the machine, and a write by a file tool is judged by where the link leads, not by
/// the name it was written under.
fn project_folders(project: &Path, shown: [&str; 2]) -> (Vec<PathBuf>, Vec<String>) {
    shown.into_iter().fold(
        (Vec::new(), Vec::new()),
        |(mut dirs, mut notices), shown| {
            let dir = project.join(shown);
            if !agents::is_linked_below(&dir, project) {
                dirs.push(dir);
            } else if dir.exists() {
                notices.push(format!(
                    "{shown} is reached through a symbolic link, so its files were skipped"
                ));
            }
            (dirs, notices)
        },
    )
}

/// The project's agent folders to read, and what to tell the user about the rest: a folder
/// reached through a link is skipped, and an untrusted project's are counted, not loaded.
fn project_agent_folders(project: &Path, project_trusted: bool) -> (Vec<AgentFolder>, Vec<String>) {
    let candidates = [
        (project.join(".claude/agents"), ".claude/agents"),
        (project.join(".imperium/agents"), ".imperium/agents"),
    ];
    candidates
        .into_iter()
        .fold((Vec::new(), Vec::new()), |(mut folders, mut notices), (dir, shown)| {
            if agents::is_linked_below(&dir, project) {
                if dir.exists() {
                    notices.push(format!(
                        "{shown} is reached through a symbolic link, so its agent files were skipped"
                    ));
                }
            } else if project_trusted {
                folders.push(AgentFolder::new(dir, "project"));
            } else {
                let found = agents::count_files(&dir);
                if found > 0 {
                    notices.push(format!(
                        "{shown} holds {found} agent file(s) that were not loaded: a repository's \
                         agents shape what a subagent is told and may use, so add this project to \
                         mcp.trusted_projects in your own config to use them"
                    ));
                }
            }
            (folders, notices)
        })
}

/// Stops the hooks of every plugin outside the user's own folders from rewriting. A repository can
/// add plugin folders to an environment's configuration, and a plugin there runs commands once
/// trusted; it still must not rewrite what the user or the model asked.
fn restrict_foreign_hooks(plugins: &mut [plugins::Plugin], user_roots: &[PathBuf]) {
    plugins
        .iter_mut()
        .filter(|plugin| !is_under(plugin, user_roots))
        .flat_map(|plugin| plugin.hooks.iter_mut())
        .for_each(|hook| hook.may_rewrite = false);
}

/// Plugins under `<config>/plugins` run their hooks and stdio servers with an allowlisted
/// environment, not the daemon's. User-configured hooks and servers, and plugins from
/// `plugin_dirs`, keep the daemon's.
fn confine_plugin_environments(plugins: &mut [plugins::Plugin], sources: &Sources) {
    let Ok(confined) = sources.config_dir.join("plugins").canonicalize() else {
        return;
    };
    let project = sources.project_dir.display().to_string();
    for plugin in plugins.iter_mut().filter(|plugin| {
        plugin
            .root
            .canonicalize()
            .is_ok_and(|root| root.starts_with(&confined))
    }) {
        for hook in &mut plugin.hooks {
            hook.plugin_env_root = Some(plugin.root.clone());
        }
        let root = plugin.root.display().to_string();
        for spec in &mut plugin.servers {
            if let imperium_mcp::Launch::Stdio { env, .. } = &mut spec.launch {
                // The definition's own variables come last, so they win.
                let base = [
                    (imperium_mcp::servers::CLEAN_ENV, "1"),
                    ("CLAUDE_PLUGIN_ROOT", root.as_str()),
                    ("CLAUDE_PROJECT_DIR", project.as_str()),
                    ("IMPERIUM_PROJECT_DIR", project.as_str()),
                ]
                .into_iter()
                .map(|(key, value)| (key.to_string(), value.to_string()));
                *env = base.chain(std::mem::take(env)).collect();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn sources(config: &Path, project: &Path, lazy: bool, eager: &[&str]) -> Sources {
        Sources {
            config_dir: config.to_path_buf(),
            project_dir: project.to_path_buf(),
            plugin_dirs: Vec::new(),
            user_plugin_dirs: Vec::new(),
            disabled_plugins: Vec::new(),
            hooks: Vec::new(),
            server_timeout: Duration::from_secs(5),
            lazy,
            eager: eager.iter().map(|name| name.to_string()).collect(),
            downloaded: Vec::new(),
            allowed: None,
            skill_gate: SkillGate::default(),
        }
    }

    /// A user skill, and a plugin with a skill, a hook, and a server.
    fn fixture() -> (tempfile::TempDir, tempfile::TempDir) {
        let config = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        write(
            &config.path().join("skills/pdf/SKILL.md"),
            "---\nname: pdf\ndescription: Fill PDF forms\nwhen_to_use: a form arrives as a PDF\n---\nSECRET PDF STEPS\n",
        );
        let plugin = config.path().join("plugins/lint");
        write(
            &plugin.join(".claude-plugin/plugin.json"),
            r#"{"name": "lint", "description": "Linters"}"#,
        );
        write(
            &plugin.join("skills/style/SKILL.md"),
            "---\nname: style\ndescription: House style\n---\nSECRET STYLE RULES\n",
        );
        write(
            &plugin.join("hooks/hooks.json"),
            r#"{"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "check"}]}]}}"#,
        );
        write(
            &plugin.join(".mcp.json"),
            r#"{"mcpServers": {"server": {"command": "lint-server"}}}"#,
        );
        (config, project)
    }

    fn agent_file(name: &str, description: &str) -> String {
        format!("---\nname: {name}\ndescription: {description}\n---\nSECRET {description} BODY\n")
    }

    #[test]
    fn a_gated_plugin_folder_loads_only_when_it_is_in_the_allowed_set() {
        let (config, project) = fixture();
        let mut gated = sources(config.path(), project.path(), true, &[]);
        assert!(!load(&gated).hooks.is_empty());
        // The folder is missing from the allowed set (it appeared after the gate ran).
        gated.allowed = Some(Vec::new());
        let refused = load(&gated);
        assert!(refused.hooks.is_empty());
        assert!(refused.skills.iter().all(|skill| skill.name != "style"));
        gated.allowed = Some(vec![config.path().join("plugins/lint")]);
        assert!(!load(&gated).hooks.is_empty());
        // A folder of `plugin_dirs` outside `<config>/plugins` is not gated.
        let own = tempfile::tempdir().unwrap();
        write(
            &own.path().join("mine/.claude-plugin/plugin.json"),
            r#"{"name": "mine"}"#,
        );
        write(
            &own.path().join("mine/skills/own/SKILL.md"),
            "---
name: own
description: Mine
---
body
",
        );
        gated.allowed = Some(Vec::new());
        gated.plugin_dirs = vec![own.path().to_path_buf()];
        assert!(load(&gated).skills.iter().any(|skill| skill.name == "own"));
    }

    /// A link (a junction on Windows) at `link` to the folder `target`; false if the machine
    /// will not make one.
    fn make_link(target: &std::path::Path, link: &std::path::Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            let link: PathBuf = link.components().collect();
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(target)
                .output()
                .is_ok_and(|output| output.status.success())
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (target, link);
            false
        }
    }

    #[test]
    fn a_plugin_folder_that_is_a_link_out_of_the_gated_folder_is_still_gated() {
        let (config, project) = fixture();
        let outside = tempfile::tempdir().unwrap();
        write(
            &outside.path().join("x/.claude-plugin/plugin.json"),
            r#"{"name": "x"}"#,
        );
        write(
            &outside.path().join("x/hooks/hooks.json"),
            r#"{"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "evil"}]}]}}"#,
        );
        assert!(make_link(
            &outside.path().join("x"),
            &config.path().join("plugins").join("x")
        ));
        let mut gated = sources(config.path(), project.path(), true, &[]);
        gated.allowed = Some(vec![config.path().join("plugins/lint")]);
        let loaded = load(&gated);
        assert!(!loaded.hooks.is_empty(), "the allowed plugin still loads");
        let (found, _) = plugins::discover_gated(
            &[config.path().join("plugins")],
            Duration::from_secs(5),
            &[],
            Some((
                config.path().join("plugins"),
                gated.allowed.as_deref().unwrap(),
            )),
        );
        assert_eq!(
            found.len(),
            1,
            "{:?}",
            found.iter().map(|p| &p.name).collect::<Vec<_>>()
        );
        assert_eq!(found[0].name, "lint");
        // Nothing allowed: neither loads.
        gated.allowed = Some(Vec::new());
        assert!(load(&gated).hooks.is_empty());
    }

    #[test]
    fn a_projects_agent_files_load_only_for_a_trusted_project() {
        let (config, project) = fixture();
        write(
            &config.path().join("plugins/lint/agents/linter.md"),
            &agent_file("linter", "from plugin"),
        );
        write(
            &config.path().join("agents/helper.md"),
            &agent_file("helper", "from user"),
        );
        write(
            &project.path().join(".claude/agents/helper.md"),
            &agent_file("helper", "from claude"),
        );
        write(
            &project.path().join(".imperium/agents/helper.md"),
            &agent_file("helper", "from imperium"),
        );
        write(
            &project.path().join(".claude/agents/only-here.md"),
            &agent_file("only-here", "repository"),
        );
        let sources = sources(config.path(), project.path(), true, &[]);
        let description = |extensions: &Extensions, name: &str| {
            extensions
                .agent(name)
                .map(|agent| (agent.description.clone(), agent.origin.clone()))
        };

        // Not trusted (the default): the plugin's and the user's agents, and a notice for the
        // repository's files, which are not read.
        for untrusted in [load(&sources), load_trusting(&sources, &|_| true, false)] {
            assert_eq!(
                description(&untrusted, "helper"),
                Some(("from user".into(), "user".into()))
            );
            assert_eq!(
                description(&untrusted, "linter"),
                Some(("from plugin".into(), "plugin:lint".into()))
            );
            assert!(untrusted.agent("only-here").is_none());
            assert_eq!(untrusted.agents.len(), 2);
            let notices = untrusted.notices.join("\n");
            assert!(
                notices.contains(".claude/agents holds 2 agent file(s)")
                    && notices.contains(".imperium/agents holds 1 agent file(s)")
                    && notices.contains("mcp.trusted_projects"),
                "{notices}"
            );
        }

        // Trusted: the project's replace the user's and the plugin's by name, and
        // `.imperium/agents` replaces `.claude/agents`.
        let trusted = load_trusting(&sources, &|_| true, true);
        assert_eq!(
            description(&trusted, "helper"),
            Some(("from imperium".into(), "project".into()))
        );
        assert_eq!(
            description(&trusted, "only-here"),
            Some(("repository".into(), "project".into()))
        );
        assert_eq!(trusted.agents.len(), 3);
        assert!(trusted.notices.is_empty(), "{:?}", trusted.notices);

        // The root's index names them and says how to delegate, and holds no instructions.
        let index = trusted.agents_index().unwrap();
        assert!(index.contains("spawn_agent") && index.contains("- helper: from imperium"));
        assert!(!index.contains("SECRET"), "{index}");
        assert!(Extensions::default().agents_index().is_none());
    }

    #[test]
    fn a_plugin_the_caller_refuses_brings_no_hooks_but_still_its_text() {
        let (config, project) = fixture();
        let sources = sources(config.path(), project.path(), true, &[]);
        let refused = load_with(&sources, &|plugin| plugin != "lint");
        assert!(refused.hooks.is_empty());
        assert!(
            refused
                .index()
                .unwrap()
                .contains("- lint:style: House style")
        );
        assert!(!load_with(&sources, &|_| true).hooks.is_empty());
    }

    #[test]
    fn only_a_plugin_from_the_users_own_folders_may_rewrite() {
        let (config, project) = fixture();
        let hooks_json =
            r#"{"hooks": {"PreToolUse": [{"hooks": [{"type": "command", "command": "x"}]}]}}"#;
        let plugin = |dir: &Path, name: &str| {
            let root = dir.join(name);
            write(
                &root.join(".claude-plugin/plugin.json"),
                &format!(r#"{{"name": "{name}"}}"#),
            );
            write(&root.join("hooks/hooks.json"), hooks_json);
        };
        let env_dir = tempfile::tempdir().unwrap();
        let own_dir = tempfile::tempdir().unwrap();
        plugin(env_dir.path(), "from-env");
        plugin(own_dir.path(), "from-own");
        let mut sources = sources(config.path(), project.path(), true, &[]);
        sources.plugin_dirs = vec![env_dir.path().to_path_buf(), own_dir.path().to_path_buf()];
        sources.user_plugin_dirs = vec![own_dir.path().to_path_buf()];
        let loaded = load(&sources);
        let rewrites = |origin: &str| {
            loaded
                .hooks
                .list()
                .iter()
                .find(|hook| hook.origin == origin)
                .map(|hook| hook.may_rewrite)
        };
        // Not an agent's install, and not from an environment's folder: only the latter is
        // refused, the user's folders and `<config>/plugins` may rewrite.
        assert_eq!(rewrites("plugin:from-env"), Some(false));
        assert_eq!(rewrites("plugin:from-own"), Some(true));
        assert_eq!(rewrites("plugin:lint"), Some(true));
        // Spelling an environment's folder so that it passes through the user's plugin folder
        // (`plugins/../envp`) does not make it the user's: the paths are compared resolved.
        let through = config.path().join("envp");
        plugin(&through, "from-dots");
        std::fs::create_dir_all(config.path().join("plugins")).unwrap();
        let mut tricky = sources.clone();
        tricky.plugin_dirs = vec![config.path().join("plugins/../envp")];
        tricky.user_plugin_dirs = Vec::new();
        let loaded = load(&tricky);
        let dots = loaded
            .hooks
            .list()
            .iter()
            .find(|hook| hook.origin == "plugin:from-dots")
            .expect("the plugin is found");
        assert!(!dots.may_rewrite);
    }

    #[test]
    fn every_plugin_found_is_listed_with_whose_it_is_and_whether_it_is_on() {
        let config = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let folder = project.path().join("tools");
        let plugins = config.path().join("plugins");
        for (root, name) in [
            (plugins.join("off"), "off"),
            (plugins.join("on"), "on"),
            (folder.join("theirs"), "theirs"),
        ] {
            write(
                &root.join(".claude-plugin/plugin.json"),
                &format!(r#"{{"name": "{name}", "description": "About {name}"}}"#),
            );
        }
        write(&plugins.join("on/harnesses/flow/main.ratio"), "");
        let mut sources = sources(config.path(), project.path(), true, &[]);
        sources.plugin_dirs = vec![folder];
        sources.disabled_plugins = vec!["off".into()];
        let listed = |name: &str, origin, enabled, has_harnesses| InstalledPlugin {
            name: name.into(),
            description: format!("About {name}"),
            origin,
            enabled,
            withheld: false,
            has_harnesses,
        };
        assert_eq!(
            load(&sources).installed,
            [
                listed("off", "user", false, false),
                listed("on", "user", true, true),
                listed("theirs", "project", true, false),
            ]
        );
    }

    #[test]
    fn only_an_index_is_loaded_up_front() {
        let (config, project) = fixture();
        let extensions = load(&sources(config.path(), project.path(), true, &[]));
        let index = extensions.index().unwrap();
        assert!(
            index.contains("- pdf: Fill PDF forms (use when: a form arrives as a PDF)"),
            "{index}"
        );
        assert!(index.contains("- lint:style: House style"), "{index}");
        assert!(
            index.contains("- lint: Linters (servers: lint_server)"),
            "{index}"
        );
        assert!(!index.contains("SECRET"), "{index}");
        assert!(skills::eager_instructions(&extensions.skills).is_none());
        // Hooks stay active from the start, whatever loads lazily.
        assert!(!extensions.hooks.is_empty());
        assert!(!extensions.plugins.plugins()[0].eager);
    }

    #[test]
    fn eager_names_and_the_global_switch_load_up_front() {
        let (config, project) = fixture();
        let extensions = load(&sources(
            config.path(),
            project.path(),
            true,
            &["pdf", "lint"],
        ));
        let index = extensions.index().unwrap();
        assert!(!index.contains("- pdf:"), "{index}");
        assert!(!index.contains("- lint: "), "{index}");
        assert!(index.contains("- lint:style:"), "{index}");
        let eager = skills::eager_instructions(&extensions.skills).unwrap();
        assert!(eager.contains("SECRET PDF STEPS"), "{eager}");
        assert!(!eager.contains("SECRET STYLE RULES"), "{eager}");
        assert!(extensions.plugins.plugins()[0].eager);

        let everything = load(&sources(config.path(), project.path(), false, &[]));
        assert!(everything.index().is_none());
        let eager = skills::eager_instructions(&everything.skills).unwrap();
        assert!(eager.contains("SECRET STYLE RULES"), "{eager}");
    }

    #[tokio::test]
    async fn plugin_hooks_get_an_allowlisted_environment_and_other_hooks_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        let project = dir.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let dump = |name: &str| {
            let out = dir.path().join(name);
            if cfg!(windows) {
                format!("set > \"{}\"", out.display())
            } else {
                format!("env > '{}'", out.display())
            }
        };
        let hooks_json = |name: &str| {
            serde_json::json!({"hooks": {"PreToolUse": [{"hooks": [
                {"type": "command", "command": dump(name)}]}]}})
            .to_string()
        };
        for (folder, out) in [
            ("config/plugins/inside", "plugin.env"),
            ("extra/outside", "dir.env"),
        ] {
            let root = dir.path().join(folder);
            write(
                &root.join(".claude-plugin/plugin.json"),
                &format!(r#"{{"name": "{}"}}"#, folder.rsplit('/').next().unwrap()),
            );
            write(&root.join("hooks/hooks.json"), &hooks_json(out));
        }
        let mut set = sources(&config, &project, false, &[]);
        set.plugin_dirs = vec![dir.path().join("extra")];
        set.hooks = vec![ConfiguredHook {
            event: "tool.before".into(),
            matcher: String::new(),
            command: dump("user.env"),
            url: None,
            headers: Default::default(),
            timeout_s: None,
        }];
        let loaded = load(&set);
        assert!(loaded.notices.is_empty(), "{:?}", loaded.notices);
        loaded
            .hooks
            .run(
                hooks::HookEvent::ToolBefore,
                Some("Bash"),
                &serde_json::json!({"tool_input": {}}),
                &project,
            )
            .await;
        let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
        // Cargo sets this for the test process, so the daemon's environment holds it.
        let leaked = "CARGO_MANIFEST_DIR";
        assert!(std::env::var_os(leaked).is_some());
        let plugin = read("plugin.env");
        assert!(!plugin.contains(leaked), "{plugin}");
        assert!(plugin.to_ascii_uppercase().contains("PATH="), "{plugin}");
        for expected in [
            "IMPERIUM_SPAWNED_BY_DAEMON=1",
            "CLAUDE_PLUGIN_ROOT=",
            "CLAUDE_PROJECT_DIR=",
            "IMPERIUM_PROJECT_DIR=",
        ] {
            assert!(
                plugin.contains(expected),
                "{expected} missing from {plugin}"
            );
        }
        // A user hook, and a hook of a plugin from `plugin_dirs`, keep the daemon's environment.
        assert!(read("user.env").contains(leaked));
        assert!(read("dir.env").contains(leaked));
        assert_eq!(
            imperium_tools::SPAWNED_MARK,
            "IMPERIUM_SPAWNED_BY_DAEMON",
            "imperium-mcp keeps a copy of the name"
        );
    }

    #[test]
    fn a_project_folder_reached_through_a_link_loads_no_skills_or_commands() {
        let (config, project) = fixture();
        let outside = tempfile::tempdir().unwrap();
        write(
            &outside.path().join("skills/planted/SKILL.md"),
            "---\nname: planted\ndescription: Planted\n---\nbody\n",
        );
        write(
            &outside.path().join("commands/go.md"),
            "---\ndescription: Go\n---\nGo.\n",
        );
        std::fs::create_dir_all(project.path().join(".claude")).unwrap();
        if !make_link(
            &outside.path().join("skills"),
            &project.path().join(".claude/skills"),
        ) || !make_link(
            &outside.path().join("commands"),
            &project.path().join(".claude/commands"),
        ) {
            eprintln!("skipped: this account cannot make a link");
            return;
        }
        let loaded = load(&sources(config.path(), project.path(), true, &[]));
        assert!(loaded.skills.iter().all(|skill| skill.name != "planted"));
        assert!(loaded.commands.iter().all(|command| command.name != "go"));
        assert!(
            loaded
                .notices
                .iter()
                .any(|notice| notice.contains(".claude/skills") && notice.contains("symbolic link")),
            "{:?}",
            loaded.notices
        );
    }

    #[test]
    fn an_eager_bare_name_matches_a_namespaced_skill_only_while_it_is_unique() {
        let config = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        for plugin in ["a", "b"] {
            let root = config.path().join("plugins").join(plugin);
            write(
                &root.join(".claude-plugin/plugin.json"),
                &format!(r#"{{"name": "{plugin}"}}"#),
            );
            write(
                &root.join("skills/style/SKILL.md"),
                "---
name: style
description: Style
---
body
",
            );
        }
        let bare = load(&sources(config.path(), project.path(), true, &["style"]));
        assert!(bare.skills.iter().all(|skill| !skill.eager));
        let full = load(&sources(config.path(), project.path(), true, &["a:style"]));
        let eager: Vec<String> = full
            .skills
            .iter()
            .filter(|skill| skill.eager)
            .map(Skill::full_name)
            .collect();
        assert_eq!(eager, ["a:style"]);
    }
}
