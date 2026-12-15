//! `mcp.list`: every configured server with its status.

use super::*;

/// `mcp.list`.
pub(crate) fn list(state: &DaemonState) -> McpListResult {
    let mut problems = Vec::new();
    let settings = current(state).unwrap_or_else(|error| {
        problems.push(error.message);
        (*state.settings()).clone()
    });
    let servers = settings
        .mcp
        .servers
        .iter()
        .map(|(name, server)| info(state, name, server))
        .collect();

    let config_dir = state.paths().config_dir();
    let mut plugin_dirs = vec![config_dir.join("plugins")];
    plugin_dirs.extend(settings.extensions.plugin_dirs.iter().cloned());
    let (plugins, mut plugin_problems) = imperium_extensions::plugins::discover(
        &plugin_dirs,
        Duration::from_secs(60),
        &imperium_extensions::plugins::agent_installed_folders(&plugin_dirs),
    );
    problems.append(&mut plugin_problems);

    let (skills, held, mut skill_problems) = discover_skills(state, &plugins, config_dir);
    problems.append(&mut skill_problems);

    // Named agents of plugins and the user (a project's are loaded per session, for trusted
    // projects only).
    let agent_folders = agent_folders(&plugins, &settings.extensions.disabled_plugins, config_dir);
    let (agents, mut agent_problems) = imperium_extensions::agents::discover(&agent_folders);
    problems.append(&mut agent_problems);

    let gate =
        crate::plugin_records::gate(state.paths(), crate::plugin_records::production_verifier());
    let plugins = plugins
        .iter()
        .map(|plugin| plugin_info(state, plugin, &gate, &settings.extensions.disabled_plugins))
        .collect();
    McpListResult {
        servers,
        plugins,
        skills: skill_infos(skills, held),
        agents: agent_infos(agents),
        user_file: state.paths().user_config_file().display().to_string(),
        problems,
    }
}

/// The skills of the user and of the plugins that load, and those an agent installed that the
/// user has not approved, which are not loaded: they are listed after the others, with why, so
/// the desktop app can offer to approve them.
fn discover_skills(
    state: &DaemonState,
    plugins: &[imperium_extensions::plugins::Plugin],
    config_dir: &Path,
) -> (
    Vec<imperium_extensions::Skill>,
    Vec<(imperium_extensions::Skill, String)>,
    Vec<String>,
) {
    let mut skill_dirs = vec![(config_dir.join("skills"), "user".to_string())];
    skill_dirs.extend(
        plugins
            .iter()
            .map(|plugin| (plugin.skills_dir(), plugin.origin())),
    );
    let skill_gate =
        crate::skill_records::gate(state.paths(), crate::plugin_records::production_verifier());
    let withheld_dirs: Vec<PathBuf> = skill_gate
        .withheld
        .iter()
        .map(|withheld| withheld.folder.clone())
        .collect();
    let (skills, problems) =
        imperium_extensions::skills::discover_gated(&skill_dirs, &withheld_dirs, &skill_gate.agent);
    let held: Vec<(imperium_extensions::Skill, String)> = skill_gate
        .withheld
        .iter()
        .filter_map(|withheld| {
            let (found, _) = imperium_extensions::skills::discover_gated(
                &[],
                &[],
                std::slice::from_ref(&withheld.folder),
            );
            found
                .into_iter()
                .next()
                .map(|skill| (skill, withheld.reason.clone()))
        })
        .collect();
    (skills, held, problems)
}

/// One plugin as `mcp.list` shows it: its record, whether it is withheld and what it holds.
fn plugin_info(
    state: &DaemonState,
    plugin: &imperium_extensions::plugins::Plugin,
    gate: &crate::plugin_records::Gate,
    disabled: &[String],
) -> PluginInfo {
    let record = crate::plugin_records::record_for(state.paths(), &plugin.root);
    let withheld = gate
        .withheld
        .iter()
        .find(|withheld| withheld.folder == plugin.root);
    PluginInfo {
        id: record.as_ref().and_then(|record| record.id.clone()),
        origin: record.as_ref().map(|record| record.origin.as_str().into()),
        withheld: withheld.is_some(),
        withheld_reason: withheld.map(|withheld| withheld.reason.clone()),
        name: plugin.name.clone(),
        root: plugin.root.display().to_string(),
        enabled: !disabled.contains(&plugin.name),
        skills: count(&plugin.skills_dir(), |path| path.join("SKILL.md").is_file()),
        commands: count(&plugin.commands_dir(), |path| {
            path.extension().is_some_and(|extension| extension == "md")
        }),
        hooks: u32::try_from(plugin.hooks.len()).unwrap_or(u32::MAX),
        servers: plugin
            .servers
            .iter()
            .map(|server| server.name.clone())
            .collect(),
        installed_from: crate::extension_install::read_source(&plugin.root),
    }
}

/// The loaded skills, then the withheld ones with the reason each is withheld.
pub(super) fn skill_infos(
    skills: Vec<imperium_extensions::Skill>,
    held: Vec<(imperium_extensions::Skill, String)>,
) -> Vec<SkillInfo> {
    skills
        .into_iter()
        .map(|skill| (skill, None))
        .chain(
            held.into_iter()
                .map(|(skill, reason)| (skill, Some(reason))),
        )
        .map(|(skill, withheld_reason)| SkillInfo {
            name: skill.name,
            description: skill.description,
            installed_from: crate::extension_install::read_source(&skill.dir),
            origin: skill.origin,
            dir: skill.dir.display().to_string(),
            withheld_reason,
        })
        .collect()
}

fn agent_infos(agents: Vec<imperium_extensions::AgentDef>) -> Vec<AgentFileInfo> {
    agents
        .into_iter()
        .map(|agent| AgentFileInfo {
            name: agent.name,
            description: agent.description,
            origin: agent.origin,
            path: agent.path.display().to_string(),
            tools: agent.tools,
            model: agent.model,
        })
        .collect()
}

/// Where named agents are read from, lowest precedence first: enabled plugins' `agents/`, then the
/// user's.
pub(super) fn agent_folders(
    plugins: &[imperium_extensions::plugins::Plugin],
    disabled: &[String],
    config_dir: &Path,
) -> Vec<imperium_extensions::AgentFolder> {
    let mut folders: Vec<imperium_extensions::AgentFolder> = plugins
        .iter()
        .filter(|plugin| !disabled.contains(&plugin.name))
        .map(|plugin| imperium_extensions::AgentFolder::new(plugin.agents_dir(), plugin.origin()))
        .collect();
    folders.push(imperium_extensions::AgentFolder::new(
        config_dir.join("agents"),
        "user",
    ));
    folders
}

/// Entries of `dir` that `keep` accepts.
pub(super) fn count(dir: &Path, keep: impl Fn(&PathBuf) -> bool) -> u32 {
    let found = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| keep(&entry.path()))
                .count()
        })
        .unwrap_or(0);
    u32::try_from(found).unwrap_or(u32::MAX)
}

pub(super) fn secret_refs(server: &McpServerSettings) -> impl Iterator<Item = &SecretRef> {
    server
        .secret_env
        .values()
        .chain(server.bearer_token.as_ref())
}

pub(super) fn info(state: &DaemonState, name: &str, server: &McpServerSettings) -> McpServerInfo {
    let missing_secrets: Vec<String> = secret_refs(server)
        .filter(|reference| matches!(state.secrets().load(&reference.secret), Ok(None)))
        .map(|reference| reference.secret.to_string())
        .collect();
    let mut status = state
        .connector_status()
        .get(name)
        .unwrap_or_else(|| McpStatus {
            state: "untested".into(),
            tools: Vec::new(),
            error: None,
            checked_at: None,
            missing_secrets: Vec::new(),
            sign_in: None,
        });
    if !server.enabled {
        status.state = "disabled".into();
    }
    status.missing_secrets = missing_secrets;
    status.sign_in = sign_in_state(state, name, server, &status);
    McpServerInfo {
        name: name.to_string(),
        config: to_wire(server),
        status,
    }
}

/// Where a remote server's OAuth sign-in stands, or `None` for a server that takes none.
pub(super) fn sign_in_state(
    state: &DaemonState,
    name: &str,
    server: &McpServerSettings,
    status: &McpStatus,
) -> Option<String> {
    let url = server.url.as_deref()?;
    if server.bearer_token.is_some()
        || server
            .headers
            .keys()
            .any(|header| header.eq_ignore_ascii_case("authorization"))
    {
        return None;
    }
    if state.connector_status().signing_in(name) {
        return Some("signing_in".into());
    }
    let store = crate::mcp::KeychainCredentials(Arc::clone(state.secrets()));
    let signed_in = state.connector_status().signed_in(name, || {
        imperium_mcp::oauth::is_signed_in(&store, name, url)
    });
    if signed_in {
        return Some("signed_in".into());
    }
    if status
        .error
        .as_deref()
        .is_some_and(|error| error.contains(NEEDS_SIGN_IN))
    {
        return Some("needs_sign_in".into());
    }
    None
}
