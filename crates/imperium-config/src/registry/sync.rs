//! Which settings may ever leave this machine, and whether a change that arrives applies by
//! itself.
//!
//! This is an allow-list that fails closed, like `imperium_policy::settings`: a sync *unit* (a
//! registry key, or a named table or list of the settings) syncs only when [`SYNC_UNITS`] names
//! it, spelled and cased exactly so. Every other key is [`SyncClass::Never`], so a setting added
//! later cannot leak by accident. A secret syncs as its name, never its value.
//!
//! The module only classifies: it reads no file, sends nothing and grants nothing. Whoever
//! exports, imports or pulls settings asks [`sync_class`], [`team_unit`] and [`sync_direction`].

use std::cmp::Ordering;

use imperium_api::RuleAction;

use super::{SettingKind, setting};
use crate::settings::{CatalogEntry, EndpointSettings};
use crate::{Budget, BudgetAction};

/// What a pull or an import does with a unit, or with one change to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncClass {
    /// It never leaves this machine, and one that arrives is dropped.
    Never,
    /// It applies by itself: it takes nothing away from what the user already refuses or caps.
    Narrow,
    /// It becomes a proposal, applied only once the user accepts it on this machine.
    Review,
}

/// How far a unit may travel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncScope {
    /// It may enter a team's shared settings.
    Team,
    /// It moves only between the user's own machines, through an export and an import.
    Personal,
}

/// One unit that may sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncUnit {
    /// Dotted path of a registry key, or of a table or list such as `models.catalog`.
    pub key: &'static str,
    /// The class of a change to the unit that [`sync_direction`] has no closer rule for.
    pub class: SyncClass,
    pub scope: SyncScope,
}

const fn team(key: &'static str) -> SyncUnit {
    SyncUnit {
        key,
        class: SyncClass::Review,
        scope: SyncScope::Team,
    }
}

const fn personal(key: &'static str) -> SyncUnit {
    SyncUnit {
        key,
        class: SyncClass::Narrow,
        scope: SyncScope::Personal,
    }
}

/// Every unit that may sync, and no other. A unit added here can leave the machine: it must hold
/// no path and no secret value, and a personal one must be a key an agent may already set.
pub const SYNC_UNITS: &[SyncUnit] = &[
    team("models.catalog"),
    // `base_url` and the name of the key's secret.
    team("endpoints"),
    // The budgets themselves; what was spent is this machine's own record.
    team("budgets.limits"),
    // The rules, in both spellings. The rest of `permissions` (path grants, folders, modes and
    // the opt-in switches) stays here.
    team("permissions.rules"),
    team("permissions.allow"),
    team("permissions.ask"),
    team("permissions.deny"),
    personal("pets.enabled"),
    personal("pets.pet"),
    personal("pets.sleep_after_minutes"),
    personal("pets.fidget"),
    // The id only; personality files are not carried.
    personal("policy.personality"),
];

/// The setting groups that never sync, whatever [`SYNC_UNITS`] says: ways into the machine, what
/// contains agents or runs programs, secrets, and this machine's folders and size. A root names
/// the key itself and everything under it, in any case, because it only ever refuses.
pub const NEVER_SYNC_ROOTS: &[&str] = &[
    "isolation",
    "limits",
    "hardware",
    "mcp",
    "hooks",
    "schedules",
    "projects",
    "web",
    "ratio",
    "harness",
    "github",
    "phone",
    "api",
    "daemon",
    "remote",
    "secrets",
    "terminal",
    "trust",
    "worktrees",
    "workspaces",
    "permissions.grants",
    "permissions.additionalDirectories",
];

/// Whether `key` is refused outright: inside one of [`NEVER_SYNC_ROOTS`], or a path of this
/// machine.
pub(super) fn never_syncs(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    let in_root = NEVER_SYNC_ROOTS.iter().any(|root| {
        lower
            .strip_prefix(root.to_ascii_lowercase().as_str())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    });
    in_root
        || setting(key)
            .is_some_and(|def| matches!(def.kind, SettingKind::Path | SettingKind::PathList))
}

/// The unit with exactly this key, if it may sync.
pub fn sync_unit(key: &str) -> Option<&'static SyncUnit> {
    SYNC_UNITS
        .iter()
        .find(|unit| unit.key == key)
        .filter(|unit| !never_syncs(unit.key))
}

/// The class of the unit `key`; [`SyncClass::Never`] for every key [`SYNC_UNITS`] does not name.
pub fn sync_class(key: &str) -> SyncClass {
    sync_unit(key).map_or(SyncClass::Never, |unit| unit.class)
}

/// Whether the unit `key` may enter a team's shared settings. False for a personal unit and for
/// every key that does not sync.
pub fn team_unit(key: &str) -> bool {
    sync_unit(key).is_some_and(|unit| unit.scope == SyncScope::Team)
}

/// Which grammar a permission rule is written in. The same tool and pattern do not mean the same
/// in both: `rm` covers `rm -rf x` in the older rules but only a bare `rm` in the lists, and an
/// older allow that would run any code is held back where the same text in `allow` applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleSpelling {
    /// An entry of `permissions.rules`, the older shape.
    Rules,
    /// An entry of the `allow`, `ask` or `deny` list.
    Lists,
}

/// One permission rule of a [`SyncChange::Rule`], without its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncRule {
    pub spelling: RuleSpelling,
    pub action: RuleAction,
}

/// One change that a pull or an import would make, for [`sync_direction`]. `before` is what this
/// machine has and `after` what arrives; `None` is an entry that is not there. The caller pairs
/// the entries of a list by their identity, named at each variant.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SyncChange<'a> {
    /// One permission rule, paired by its tool and pattern exactly as written. A rule that moves
    /// between `permissions.rules` and the lists may be paired too: it is judged as one rule
    /// removed and another added.
    Rule {
        before: Option<SyncRule>,
        after: Option<SyncRule>,
    },
    /// One budget, paired by `id`.
    Budget {
        before: Option<&'a Budget>,
        after: Option<&'a Budget>,
    },
    /// One row of the model table, paired by `id`.
    Model {
        before: Option<&'a CatalogEntry>,
        after: Option<&'a CatalogEntry>,
    },
    /// One endpoint, paired by its name.
    Endpoint {
        before: Option<&'a EndpointSettings>,
        after: Option<&'a EndpointSettings>,
    },
    /// The address or revision a policy pack is pinned to.
    PolicyPackPin,
    /// The runtime kind or image of an environment template.
    EnvironmentRuntime,
    /// A skill, plugin or mod of a shared lock list.
    Extension,
    /// The value of any other setting, by its key.
    Value(&'a str),
}

/// Whether `change` applies by itself or waits for the user. A change nothing here knows to be
/// narrowing is [`SyncClass::Review`]; one that changes nothing is [`SyncClass::Narrow`].
pub fn sync_direction(change: &SyncChange<'_>) -> SyncClass {
    let narrows = match *change {
        SyncChange::Rule { before, after } => rule_narrows(before, after),
        SyncChange::Budget { before, after } => budget_narrows(before, after),
        // A new address or model decides who is sent the work, and agents read model cards.
        SyncChange::Model { before, after } => before == after,
        SyncChange::Endpoint { before, after } => before == after,
        SyncChange::PolicyPackPin | SyncChange::EnvironmentRuntime | SyncChange::Extension => false,
        SyncChange::Value(key) => return sync_class(key),
    };
    if narrows {
        SyncClass::Narrow
    } else {
        SyncClass::Review
    }
}

/// A rule narrows when it gets stricter (allow, then ask, then deny). A call without a rule falls
/// to the permission mode, so a new ask or deny narrows and a removed one widens; for an allow it
/// is the other way round. Actions compare only within one spelling; across the two, the removal
/// and the addition must each narrow.
fn rule_narrows(before: Option<SyncRule>, after: Option<SyncRule>) -> bool {
    let removal_narrows = |rule: SyncRule| rule.action == RuleAction::Allow;
    let addition_narrows = |rule: SyncRule| rule.action > RuleAction::Allow;
    match (before, after) {
        (Some(before), Some(after)) if before.spelling == after.spelling => {
            after.action >= before.action
        }
        (before, after) => before.is_none_or(removal_narrows) && after.is_none_or(addition_narrows),
    }
}

/// A budget narrows when it is new, or when it still counts the same calls over the same window,
/// raises neither limit and acts at least as strictly. Its name is only a label.
fn budget_narrows(before: Option<&Budget>, after: Option<&Budget>) -> bool {
    let (Some(before), Some(after)) = (before, after) else {
        return before.is_none();
    };
    // Named in full, so a field added to a budget must be placed here.
    let Budget {
        id,
        name: _,
        scope,
        target,
        window,
        tokens,
        cost_usd,
        thresholds,
        action,
    } = after;
    let same_calls = *id == before.id
        && *scope == before.scope
        && *target == before.target
        && *window == before.window;
    same_calls
        && *thresholds == before.thresholds
        && !cap_raised(before.tokens, *tokens)
        && !cap_raised(before.cost_usd, *cost_usd)
        && strictness(*action) >= strictness(before.action)
}

/// Whether a limit went up or away. Amounts that do not compare (not a number) count as raised.
fn cap_raised<T: PartialOrd>(before: Option<T>, after: Option<T>) -> bool {
    match (before, after) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(before), Some(after)) => !matches!(
            after.partial_cmp(&before),
            Some(Ordering::Less | Ordering::Equal)
        ),
    }
}

fn strictness(action: BudgetAction) -> u8 {
    match action {
        BudgetAction::Warn => 0,
        BudgetAction::Ask => 1,
        BudgetAction::Block => 2,
    }
}
