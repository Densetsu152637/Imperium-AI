//! `imperium permissions migrate --dry-run`: how the saved permission rules convert to Claude
//! Code's allow, ask and deny lists, what is held for review, what the repositories' files add,
//! and every change to what runs unasked. It reads the user's `config.toml`, the environments
//! file and each local environment's own files, and writes nothing.

use anyhow::{Context, bail};
use imperium_api::{PermissionRule, RuleAction};
use imperium_config::{EnvironmentConfig, Paths, Source};
use imperium_policy::migrate::{
    ReportInput, RepositoryInput, Scope, ScopeInput, report as build_report,
};
use imperium_protocol::methods::EnvironmentInfo;
use imperium_protocol::permissions as wire;
use serde::Deserialize;

/// `environments.json`, as far as the report needs it.
#[derive(Debug, Default, Deserialize)]
struct EnvironmentsFile {
    #[serde(default)]
    environments: Vec<EnvironmentInfo>,
}

pub fn migrate(dry_run: bool) -> anyhow::Result<()> {
    if !dry_run {
        bail!(
            "nothing is converted on disk yet: your saved rules are read as they are. Run \
             `imperium permissions migrate --dry-run` to see how they will convert"
        );
    }
    let paths = Paths::from_env()?;
    print!("{}", render(&paths)?);
    Ok(())
}

/// The report for the configuration under `paths`.
fn render(paths: &Paths) -> anyhow::Result<String> {
    let config = imperium_config::load(paths, None, std::env::vars())
        .context("could not read your configuration")?;
    let settings = config
        .settings()
        .context("your configuration is not valid")?;
    let isolation_tier_set = config
        .explain("isolation.tier")
        .and_then(|explained| explained.source)
        .is_some_and(|source| !matches!(source, Source::Default));
    let mut input = ReportInput {
        scopes: vec![ScopeInput {
            label: "your rules".to_string(),
            scope: Scope::User,
            legacy: settings.permissions.rules.clone(),
            needs_review: settings.permissions.needs_review.clone(),
            allow: settings.permissions.allow.clone(),
            ask: settings.permissions.ask.clone(),
            deny: settings.permissions.deny.clone(),
            additional_directories: settings.permissions.additional_directories.clone(),
        }],
        repositories: Vec::new(),
        isolation_tier_set,
    };
    for environment in stored_environments(paths)? {
        let label = if environment.name.trim().is_empty() {
            environment.id.clone()
        } else {
            environment.name.clone()
        };
        input.scopes.push(ScopeInput {
            label: format!("environment {label}"),
            scope: Scope::Environment,
            legacy: environment
                .permissions
                .rules
                .iter()
                .map(rule_from_wire)
                .collect(),
            // An environment's rules are still only in the older shape.
            needs_review: Vec::new(),
            allow: Vec::new(),
            ask: Vec::new(),
            deny: Vec::new(),
            additional_directories: Vec::new(),
        });
        // Only a local environment has files of its own to read.
        let Some(folder) = environment
            .folders
            .first()
            .filter(|_| !environment.runtime.is_remote())
        else {
            continue;
        };
        let applied =
            EnvironmentConfig::load(std::path::Path::new(folder), &environment.id).apply(&settings);
        let read = applied.repository_permissions;
        if read.is_empty() {
            continue;
        }
        let rules = |list: &[imperium_config::RepositoryRule]| -> Vec<String> {
            list.iter().map(|rule| rule.rule.clone()).collect()
        };
        input.repositories.push(RepositoryInput {
            label,
            ask: rules(&read.ask),
            deny: rules(&read.deny),
            held_allow: rules(&read.held_allow),
            ignored: read.ignored.clone(),
            malformed: read
                .malformed
                .iter()
                .map(|file| file.display().to_string())
                .collect(),
        });
    }
    Ok(build_report(&input).render())
}

/// The saved environments; a missing file is none, and one that cannot be read is an error.
pub(crate) fn stored_environments(paths: &Paths) -> anyhow::Result<Vec<EnvironmentInfo>> {
    let file = paths.data_dir().join("environments.json");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(error).with_context(|| format!("could not read {}", file.display()));
        }
    };
    let parsed: EnvironmentsFile =
        serde_json::from_str(&text).with_context(|| format!("{} is not valid", file.display()))?;
    Ok(parsed.environments)
}

fn rule_from_wire(rule: &wire::PermissionRule) -> PermissionRule {
    PermissionRule {
        tool: rule.tool.clone(),
        pattern: rule.pattern.clone(),
        action: match rule.action {
            wire::RuleAction::Allow => RuleAction::Allow,
            wire::RuleAction::Ask => RuleAction::Ask,
            wire::RuleAction::Deny => RuleAction::Deny,
        },
    }
}
