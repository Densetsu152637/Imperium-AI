//! The authority a harness turn runs with.

use super::*;

/// The session's scope for a harness turn: the agent's tools (none without
/// a dispatcher, but the turn's change set), the main conversation, whether anyone attends and
/// the run's caps.
/// For a subagent it is then narrowed to its parent's authority ([`subagent_scope`]).
pub(super) fn scope(harness: &Harness, side: &AgentSide) -> Result<Scope, String> {
    let own = authority(
        side.dispatcher
            .as_ref()
            .map(|_| side.tools.iter().map(|t| t.name.as_str())),
        side.changes.is_some(),
        side.attended,
        harness.cost_cap,
        harness.token_cap,
    );
    match &side.parent {
        Some(parent) => subagent_scope(parent, &own),
        None => Ok(own),
    }
}

/// An agent's authority as a Ratio scope: the tools it may call (`None`: no tools), whether it has
/// the turn's change set, whether anyone attends, and the caps.
///
/// The session's permission mode is not in it: the user may change the mode during the turn, and
/// the session's judge reads it afresh for every call. So the scope's mode stays `full`, which
/// limits nothing, and a narrower mode in a frame is always one that the program itself set.
pub(crate) fn authority<'a>(
    tools: Option<impl Iterator<Item = &'a str>>,
    changes: bool,
    attended: bool,
    cost_cap: Option<u64>,
    token_cap: Option<u64>,
) -> Scope {
    let mut scope = Scope {
        commitments: Default::default(),
        ..Scope::session()
    };
    let mut tools: Vec<&str> = match tools {
        Some(tools) => tools.collect(),
        None => Vec::new(),
    };
    if changes {
        tools.push(crate::turn_changes::TOOL);
    }
    // A name that is not a plain tool name (a pattern) widens nothing: it is left out.
    scope.tools = ToolSet::of(
        tools
            .into_iter()
            .filter(|t| !t.contains(['*', '?']))
            .filter_map(ToolPat::parse),
    );
    scope.attended = attended;
    scope.context = Context::Main;
    scope.location = Location::Any;
    scope.budget.cost = cost_cap;
    scope.budget.tokens = token_cap;
    scope
}
