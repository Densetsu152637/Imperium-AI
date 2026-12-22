//! What a session may do in a project, and what it gains by moving to another one: the lines
//! `session.move` shows the user before a move that widens it ([`widened`]).
//!
//! The comparison errs towards naming a change: a limit of the old project that the new one does
//! not repeat word for word is named, even when the new project has a stricter one of its own.

use std::path::{Path, PathBuf};

use imperium_config::{EnvironmentSettings, Settings};
use imperium_protocol::methods::{EnvironmentPlugins, EnvironmentRuntime};
use imperium_protocol::permissions::{PathMode, PermissionSet, RuleAction};

use super::plugin_switch;

/// What a session may do in one project.
#[derive(Debug)]
pub(super) struct Reach {
    /// The project's name, as the user reads it.
    pub name: String,
    /// The user's settings narrowed by the project's own configuration files.
    pub settings: EnvironmentSettings,
    /// The project's own path grants and rules.
    pub permissions: PermissionSet,
    pub plugins: EnvironmentPlugins,
    pub runtime: EnvironmentRuntime,
    /// The folders the session's tools use there.
    pub folders: Vec<String>,
    /// The session also gets the git worktrees of the project's repositories.
    pub project_worktrees: bool,
    /// Commands keep the GitHub CLI's login.
    pub session_gh: bool,
    /// The MCP servers the project's own files start.
    pub servers: Vec<String>,
}

/// The settings a project's file narrows that the lines below compare on their own; what is left
/// of `EnvironmentSettings.applied` is named as written.
const COMPARED_APART: [&str; 8] = [
    "instructions added",
    "policy.personality",
    "permissions.mode",
    "permissions.rules:",
    "isolation.",
    "extensions.",
    "mcp.servers.",
    "plugins:",
];

/// What the session may do in `to` that it could not in `from`, one sentence each. `user` is the
/// user's own settings; a `read_only` session gains only reading.
pub(super) fn widened(from: &Reach, to: &Reach, user: &Settings, read_only: bool) -> Vec<String> {
    let mut lines = Vec::new();
    lines.extend(runtime_line(from, to));
    lines.extend(folder_lines(from, to, read_only));
    lines.extend(isolation_lines(from, to));
    lines.extend(rule_lines(from, to));
    lines.extend(extension_lines(from, to, user));
    if to.session_gh && !from.session_gh {
        lines.push("Its commands can use your GitHub sign-in.".into());
    }
    lines.extend(
        from.settings
            .applied
            .iter()
            .filter(|line| !COMPARED_APART.iter().any(|known| line.starts_with(known)))
            .filter(|line| !to.settings.applied.contains(line))
            .map(|line| format!("A limit of {} no longer applies: {line}.", from.name)),
    );
    let mut seen = std::collections::HashSet::new();
    lines.retain(|line| seen.insert(line.clone()));
    lines
}

/// Where a runtime's tools run, as the user reads it.
fn place(runtime: &EnvironmentRuntime) -> String {
    match runtime {
        EnvironmentRuntime::Local => "this computer".into(),
        EnvironmentRuntime::Docker {
            container: Some(container),
            ..
        } => format!("the container {container}"),
        EnvironmentRuntime::Docker { image, .. } => format!("a container of {image}"),
        EnvironmentRuntime::Wsl { distro } => format!("the WSL distribution {distro}"),
        EnvironmentRuntime::Ssh { host } => format!("the computer {host}"),
    }
}

/// Whether each command runs in a new container of an image.
fn fresh_container(runtime: &EnvironmentRuntime) -> bool {
    match runtime {
        EnvironmentRuntime::Docker { container, .. } => container.is_none(),
        _ => false,
    }
}

/// A move to another place to run. A fresh container with the project's folders mounted is only
/// narrower than this computer, so that change is not named.
fn runtime_line(from: &Reach, to: &Reach) -> Option<String> {
    let contained = from.runtime == EnvironmentRuntime::Local && fresh_container(&to.runtime);
    (from.runtime != to.runtime && !contained).then(|| {
        format!(
            "Its tools run on {}, not on {}.",
            place(&to.runtime),
            place(&from.runtime)
        )
    })
}

/// A path to compare: the real one of a local folder, else as written.
fn comparable(path: &str, remote: bool) -> PathBuf {
    let written = PathBuf::from(path);
    if remote {
        return written;
    }
    written.canonicalize().unwrap_or(written)
}

fn folder_lines(from: &Reach, to: &Reach, read_only: bool) -> Vec<String> {
    let remote = to.runtime.is_remote();
    // Paths of two machines are not the same folder, whatever they are called.
    let same_machine = from.runtime == to.runtime || !(remote || from.runtime.is_remote());
    let had: Vec<(PathBuf, PathMode)> = if same_machine {
        let folders = from
            .folders
            .iter()
            .map(|folder| (comparable(folder, remote), PathMode::ReadWrite));
        let grants = from
            .permissions
            .grants
            .iter()
            .map(|grant| (comparable(grant.path.trim(), remote), grant.mode));
        folders.chain(grants).collect()
    } else {
        Vec::new()
    };
    let covered = |path: &Path, mode: PathMode| {
        had.iter().any(|(known, known_mode)| {
            path.starts_with(known) && (mode == PathMode::Read || *known_mode == mode)
        })
    };
    let folder_mode = if read_only {
        PathMode::Read
    } else {
        PathMode::ReadWrite
    };
    let verb = |mode: PathMode| match mode {
        PathMode::Read => "read",
        PathMode::ReadWrite => "read and change",
    };
    let mut lines: Vec<String> = to
        .folders
        .iter()
        .filter(|folder| !covered(&comparable(folder, remote), folder_mode))
        .map(|folder| format!("It can {} files in {folder}.", verb(folder_mode)))
        .collect();
    let same_folders = lines.is_empty();
    lines.extend(
        to.permissions
            .grants
            .iter()
            .filter(|grant| !covered(&comparable(grant.path.trim(), remote), grant.mode))
            .map(|grant| {
                format!(
                    "It can {} files in {}, outside the project's folders.",
                    verb(grant.mode),
                    grant.path.trim()
                )
            }),
    );
    if to.project_worktrees && !(from.project_worktrees && same_folders) {
        lines.push(format!(
            "It can use the other git worktrees of {}'s repositories.",
            to.name
        ));
    }
    lines
}

fn tier_rank(tier: &str) -> u8 {
    match tier {
        "os" => 1,
        "container" => 2,
        _ => 0,
    }
}

fn isolation_lines(from: &Reach, to: &Reach) -> Vec<String> {
    let (had, has) = (
        &from.settings.settings.isolation,
        &to.settings.settings.isolation,
    );
    let mut lines = Vec::new();
    if tier_rank(&has.tier) < tier_rank(&had.tier) {
        lines.push(format!(
            "Its commands are less isolated: the {} tier, not {}.",
            has.tier, had.tier
        ));
    }
    if has.network && !had.network {
        lines.push("Its commands can use the network.".into());
    }
    lines
}

/// A project's rules by what they do, as text: its saved ones and those of its own files.
#[derive(Default)]
struct Rules {
    allow: Vec<String>,
    ask: Vec<String>,
    deny: Vec<String>,
}

fn rule_text(tool: &str, pattern: &str) -> String {
    let (tool, pattern) = (tool.trim(), pattern.trim());
    if pattern.is_empty() {
        tool.to_string()
    } else {
        format!("{tool} {pattern}")
    }
}

fn rules_of(reach: &Reach) -> Rules {
    let mut rules = Rules::default();
    for rule in &reach.permissions.rules {
        let list = match rule.action {
            RuleAction::Allow => &mut rules.allow,
            RuleAction::Ask => &mut rules.ask,
            RuleAction::Deny => &mut rules.deny,
        };
        list.push(rule_text(&rule.tool, &rule.pattern));
    }
    for rule in &reach.settings.permission_rules {
        let list = match rule.action {
            imperium_api::RuleAction::Allow => &mut rules.allow,
            imperium_api::RuleAction::Ask => &mut rules.ask,
            imperium_api::RuleAction::Deny => &mut rules.deny,
        };
        list.push(rule_text(&rule.tool, &rule.pattern));
    }
    let repository = &reach.settings.repository_permissions;
    rules
        .ask
        .extend(repository.ask.iter().map(|rule| rule.rule.clone()));
    rules
        .deny
        .extend(repository.deny.iter().map(|rule| rule.rule.clone()));
    rules
}

fn rule_lines(from: &Reach, to: &Reach) -> Vec<String> {
    let (had, has) = (rules_of(from), rules_of(to));
    let allowed = has
        .allow
        .iter()
        .filter(|rule| !had.allow.contains(rule))
        .map(|rule| format!("It runs this without asking: {rule}."));
    // A rule that asked is kept by one that refuses the same.
    let unasked = had
        .ask
        .iter()
        .filter(|rule| !has.ask.contains(rule) && !has.deny.contains(rule))
        .map(|rule| format!("The rule to ask before this no longer applies: {rule}."));
    let unrefused = had
        .deny
        .iter()
        .filter(|rule| !has.deny.contains(rule))
        .map(|rule| format!("The rule that refuses this no longer applies: {rule}."));
    allowed.chain(unasked).chain(unrefused).collect()
}

fn extension_lines(from: &Reach, to: &Reach, user: &Settings) -> Vec<String> {
    // The same name in another project's files is another program.
    let same_files = from.folders.first() == to.folders.first();
    let mut lines: Vec<String> = to
        .servers
        .iter()
        .filter(|name| !(same_files && from.servers.contains(name)))
        .map(|name| format!("It can use the MCP server {name} of {}.", to.name))
        .collect();
    let had = &from.settings.settings.extensions.plugin_dirs;
    lines.extend(
        to.settings
            .settings
            .extensions
            .plugin_dirs
            .iter()
            .filter(|dir| !had.contains(dir))
            .map(|dir| format!("It loads the plugins in {}.", dir.display())),
    );
    lines.extend(plugin_lines(from, to, &user.extensions.disabled_plugins));
    lines
}

/// The plugins one project turns on or off and the other does not. One that goes off is named
/// too: it may be a check on what the agents do.
fn plugin_lines(from: &Reach, to: &Reach, user_off: &[String]) -> Vec<String> {
    let on = |reach: &Reach, name: &str| {
        plugin_switch(
            name,
            user_off,
            &reach.settings.repo_disabled_plugins,
            &reach.plugins,
        )
        .on
    };
    let mut names: Vec<&String> = [from, to]
        .into_iter()
        .flat_map(|reach| {
            reach
                .settings
                .repo_disabled_plugins
                .iter()
                .chain(&reach.plugins.enabled)
                .chain(&reach.plugins.disabled)
        })
        .collect();
    names.sort();
    names.dedup();
    names
        .into_iter()
        .filter_map(|name| match (on(from, name), on(to, name)) {
            (false, true) => Some(format!("The plugin {name} is turned on.")),
            (true, false) => Some(format!(
                "The plugin {name} is turned off, and with it any check it makes."
            )),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use imperium_config::{Config, Layer};
    use imperium_protocol::permissions::{PathGrant, PermissionRule};

    use super::*;

    fn user() -> Settings {
        Config::from_layers([Layer::defaults()]).settings().unwrap()
    }

    /// A project with no rules of its own, over `folder`.
    fn project(name: &str, folder: &str) -> Reach {
        Reach {
            name: name.into(),
            settings: EnvironmentSettings::unchanged(user()),
            permissions: PermissionSet::default(),
            plugins: EnvironmentPlugins::default(),
            runtime: EnvironmentRuntime::Local,
            folders: vec![folder.into()],
            project_worktrees: false,
            session_gh: false,
            servers: Vec::new(),
        }
    }

    fn rule(tool: &str, pattern: &str, action: RuleAction) -> PermissionRule {
        PermissionRule {
            tool: tool.into(),
            pattern: pattern.into(),
            action,
        }
    }

    fn lines(from: &Reach, to: &Reach) -> Vec<String> {
        widened(from, to, &user(), false)
    }

    #[test]
    fn a_project_that_allows_the_same_or_less_names_nothing() {
        let mut from = project("one", "/work/one");
        from.permissions.rules = vec![rule("run_command", "cargo", RuleAction::Allow)];
        let mut to = project("two", "/work/one/part");
        to.permissions.rules = vec![rule("run_command", "rm", RuleAction::Deny)];
        assert_eq!(lines(&from, &to), Vec::<String>::new());
    }

    #[test]
    fn a_new_folder_and_a_wider_grant_are_named() {
        let mut from = project("one", "/work/one");
        from.permissions.grants = vec![PathGrant {
            path: "/cache".into(),
            mode: PathMode::Read,
        }];
        let mut to = project("two", "/work/two");
        to.permissions.grants = vec![PathGrant {
            path: "/cache".into(),
            mode: PathMode::ReadWrite,
        }];
        assert_eq!(
            lines(&from, &to),
            [
                "It can read and change files in /work/two.",
                "It can read and change files in /cache, outside the project's folders.",
            ]
        );
        assert_eq!(
            widened(&from, &to, &user(), true)[0],
            "It can read files in /work/two."
        );
    }

    /// A name that only begins with the old folder's is another folder.
    #[test]
    fn a_folder_beside_the_old_one_is_new() {
        let from = project("one", "/work/one");
        let to = project("two", "/work/one-more");
        assert_eq!(lines(&from, &to).len(), 1);
    }

    #[test]
    fn a_gained_allow_and_a_lost_ask_or_deny_are_named() {
        let mut from = project("one", "/work");
        from.permissions.rules = vec![
            rule("run_command", "npm publish", RuleAction::Ask),
            rule("run_command", "rm", RuleAction::Deny),
            rule("web_fetch", "", RuleAction::Ask),
        ];
        let mut to = project("two", "/work");
        to.permissions.rules = vec![
            rule("run_command", "cargo", RuleAction::Allow),
            rule("web_fetch", "", RuleAction::Deny),
        ];
        assert_eq!(
            lines(&from, &to),
            [
                "It runs this without asking: run_command cargo.",
                "The rule to ask before this no longer applies: run_command npm publish.",
                "The rule that refuses this no longer applies: run_command rm.",
            ]
        );
    }

    #[test]
    fn a_looser_tier_the_network_and_a_lost_limit_are_named() {
        let mut from = project("one", "/work");
        from.settings.settings.isolation.tier = "container".into();
        from.settings.settings.isolation.network = false;
        from.settings.applied = vec![
            "isolation.tier = container".into(),
            "ratio.enabled = false".into(),
            "instructions added".into(),
        ];
        let mut to = project("two", "/work");
        to.settings.settings.isolation.tier = "os".into();
        to.settings.settings.isolation.network = true;
        assert_eq!(
            lines(&from, &to),
            [
                "Its commands are less isolated: the os tier, not container.",
                "Its commands can use the network.",
                "A limit of one no longer applies: ratio.enabled = false.",
            ]
        );
        assert_eq!(lines(&to, &from), Vec::<String>::new());
    }

    #[test]
    fn plugins_servers_and_the_github_sign_in_are_named() {
        let mut from = project("one", "/one");
        from.plugins.disabled = vec!["lint".into()];
        from.servers = vec!["db".into()];
        let mut to = project("two", "/one/two");
        to.plugins.disabled = vec!["guard".into()];
        to.servers = vec!["db".into()];
        to.session_gh = true;
        assert_eq!(
            lines(&from, &to),
            [
                "It can use the MCP server db of two.",
                "The plugin guard is turned off, and with it any check it makes.",
                "The plugin lint is turned on.",
                "Its commands can use your GitHub sign-in.",
            ]
        );
    }

    #[test]
    fn another_machine_shares_no_folder_with_this_one() {
        let from = project("one", "/work");
        let mut to = project("two", "/work");
        to.runtime = EnvironmentRuntime::Ssh {
            host: "build".into(),
        };
        assert_eq!(
            lines(&from, &to),
            [
                "Its tools run on the computer build, not on this computer.",
                "It can read and change files in /work.",
            ]
        );
    }
}
