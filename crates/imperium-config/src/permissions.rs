//! The global `[permissions]` table: path grants outside environments and allow / ask / deny
//! rules on tool calls (see docs/05-tools-and-isolation.md#permissions). Like
//! [`crate::set_user_setting`], saving keeps the file's comments, formatting, and unknown keys,
//! and a change that leaves the configuration invalid is undone.
//!
//! ```toml
//! [permissions]
//! grants = [{ path = "~/.cargo", mode = "read_write" }, { path = "~/.rustup", mode = "read" }]
//! rules = [
//!   { tool = "run_command", pattern = "cargo test", action = "allow" },
//!   { tool = "*", pattern = "**/.env", action = "deny" },
//! ]
//! ```

use imperium_api::{PathGrant, PathMode, PermissionMode, PermissionRule, RuleAction, SubagentPush};
use serde::{Deserialize, Serialize};
use toml_edit::{Array, InlineTable, Item, Table, Value};

use crate::registry::edit_user_file;
use crate::{Paths, SetError};

/// Grants and rules that apply to every session, beside its environment's own.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct PermissionSettings {
    pub grants: Vec<PathGrant>,
    pub rules: Vec<PermissionRule>,
    /// The permission mode new sessions start in (`ask`, `default`, `auto`, `accept_edits`,
    /// `plan`, `full`); each session can change its own.
    pub mode: PermissionMode,
    /// What a subagent's `git push` does: `deny` (the default) refuses it in every mode, `ask`
    /// asks the user each time. The root agent is not affected.
    pub subagent_push: SubagentPush,
    /// `[permissions.auto]`: the classifier behind the `auto` mode.
    pub auto: AutoPermissionSettings,
}

/// `[permissions.auto]`: the classifier that decides, in `auto` mode, whether a call that would
/// ask the user may run (see docs/05-tools-and-isolation.md#auto-mode-implemented).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct AutoPermissionSettings {
    /// The model that classifies: a model table `id` or `<endpoint>:<model>` spec of a row in
    /// the table. Unset, routing picks the cheapest basic-tier model, on this machine when the
    /// session's model runs here. A named hosted row is refused for a session whose model is
    /// local (the call would leave the machine), and the user is asked instead.
    pub model: Option<String>,
    /// Seconds one classification may take, a local model's loading included; a late answer is
    /// an ask.
    pub timeout_s: u64,
    /// Consecutive classifications that ended in an ask or an error after which the classifier
    /// rests for `cooldown_s` seconds and every call asks; 0 never rests.
    pub max_fallbacks: u32,
    /// Seconds the classifier rests after `max_fallbacks` fallbacks in a row.
    pub cooldown_s: u64,
}

impl Default for AutoPermissionSettings {
    fn default() -> Self {
        AutoPermissionSettings {
            model: None,
            timeout_s: 20,
            max_fallbacks: 3,
            cooldown_s: 300,
        }
    }
}

/// Replaces the user file's `[permissions]` grants and rules (an empty list removes its key).
/// Returns them as loaded back.
pub fn save_permissions(
    paths: &Paths,
    permissions: &PermissionSettings,
    env: impl IntoIterator<Item = (String, String)>,
) -> Result<PermissionSettings, SetError> {
    let config = edit_user_file(paths, env, |document| {
        if document.get("permissions").is_none() {
            document.insert("permissions", Item::Table(Table::new()));
        }
        let table = document
            .get_mut("permissions")
            .and_then(Item::as_table_like_mut)
            .ok_or("permissions in the user config is not a table")?;
        let grants: Array = permissions.grants.iter().map(grant_value).collect();
        let rules: Array = permissions.rules.iter().map(rule_value).collect();
        for (key, list) in [("grants", grants), ("rules", rules)] {
            if list.is_empty() {
                table.remove(key);
            } else {
                table.insert(key, Item::Value(Value::Array(multiline(list))));
            }
        }
        if table.is_empty() {
            document.remove("permissions");
        }
        Ok(())
    })?;
    Ok(config.settings().map_err(SetError::Rejected)?.permissions)
}

/// One item per line, so the file stays readable as lists grow.
fn multiline(mut list: Array) -> Array {
    for item in list.iter_mut() {
        item.decor_mut().set_prefix("\n  ");
    }
    list.set_trailing("\n");
    list.set_trailing_comma(true);
    list
}

fn grant_value(grant: &PathGrant) -> Value {
    let mut table = InlineTable::new();
    table.insert("path", grant.path.trim().into());
    let mode = match grant.mode {
        PathMode::Read => "read",
        PathMode::ReadWrite => "read_write",
    };
    table.insert("mode", mode.into());
    Value::InlineTable(table)
}

fn rule_value(rule: &PermissionRule) -> Value {
    let mut table = InlineTable::new();
    table.insert("tool", rule.tool.trim().into());
    if !rule.pattern.trim().is_empty() {
        table.insert("pattern", rule.pattern.trim().into());
    }
    let action = match rule.action {
        RuleAction::Allow => "allow",
        RuleAction::Ask => "ask",
        RuleAction::Deny => "deny",
    };
    table.insert("action", action.into());
    Value::InlineTable(table)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permissions_round_trip_through_the_user_file_keeping_comments() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(
            paths.user_config_file(),
            "# my settings\n[agents]\nmax_steps = 12\n",
        )
        .unwrap();
        let wanted = PermissionSettings {
            grants: vec![PathGrant {
                path: "~/.cargo".into(),
                mode: PathMode::ReadWrite,
            }],
            rules: vec![
                PermissionRule {
                    tool: "run_command".into(),
                    pattern: "cargo test".into(),
                    action: RuleAction::Allow,
                },
                PermissionRule {
                    tool: "*".into(),
                    pattern: String::new(),
                    action: RuleAction::Ask,
                },
            ],
            mode: PermissionMode::Default,
            subagent_push: SubagentPush::Deny,
            auto: AutoPermissionSettings::default(),
        };
        let saved = save_permissions(&paths, &wanted, Vec::new()).unwrap();
        assert_eq!(saved, wanted);
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(text.contains("# my settings"), "{text}");
        assert!(text.contains("max_steps = 12"), "{text}");
        assert!(text.contains(r#"mode = "read_write""#), "{text}");

        let cleared = save_permissions(&paths, &PermissionSettings::default(), Vec::new()).unwrap();
        assert_eq!(cleared, PermissionSettings::default());
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(!text.contains("[permissions]"), "{text}");
    }
}
