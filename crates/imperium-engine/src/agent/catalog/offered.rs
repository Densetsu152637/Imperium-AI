//! What is offered directly while loading is on: the core tools and the two loader tools.

use super::*;

/// The tools offered directly while loading is on, in the order of the full list: the file and
/// command tools, and the loop's own protocol tools when the agent has them.
const CORE_TOOLS: [&str; 15] = [
    "read_file",
    "write_file",
    "edit_file",
    "list_dir",
    "glob",
    "grep",
    "run_command",
    "run_script",
    "context_load",
    LOAD_SKILL,
    ACTIVATE_PLUGIN,
    "request_clarification",
    "update_state",
    crate::board::BOARD_READ,
    crate::board::BOARD_POST,
];

/// What the system prompt says about the two loader tools while loading is on.
pub(in crate::agent) const LOADER_SENTENCE: &str = "Tools that are not in your tool list are used in two steps: tool_search finds them and shows their parameters, and call_tool runs one by name with those arguments.";

/// A loader costs more than it saves when fewer tools than this are deferred.
pub(super) const MIN_DEFERRED: usize = 3;

/// Whether the tool is offered directly while loading is on.
pub(in crate::agent) fn is_core(name: &str) -> bool {
    CORE_TOOLS.contains(&name)
}

/// The names kept in the offered list while loading is on.
pub(in crate::agent) fn core_names() -> Vec<String> {
    CORE_TOOLS.iter().map(|name| (*name).to_string()).collect()
}

/// The `call_tool` tool as the model sees it.
pub(in crate::agent) fn call_tool_spec() -> ToolSpec {
    tool_spec(contract::call_tool())
}

/// `tool_search` with its description fixed from the names of the deferred built-in tools.
pub(super) fn tool_search_spec(deferred: &[String]) -> ToolSpec {
    let definition = contract::tool_search();
    let description = if deferred.is_empty() {
        format!(
            "{} It finds the tools of connected MCP servers and activated plugins.",
            definition.description
        )
    } else {
        format!(
            "{} Tools you can reach this way: {}, and the tools of connected MCP servers and \
             activated plugins: search for them.",
            definition.description,
            deferred.join(", ")
        )
    };
    ToolSpec {
        name: definition.name.into(),
        description,
        parameters: definition.parameters,
    }
}

/// The positions in `specs` of the tools that are deferred while loading is on, with the
/// default core (an agent decides its own: `Agent::deferred_of`).
#[cfg(test)]
pub(in crate::agent) fn deferred_indices(specs: &[ToolSpec]) -> Vec<usize> {
    specs
        .iter()
        .enumerate()
        .filter(|(_, spec)| !is_core(&spec.name))
        .map(|(index, _)| index)
        .collect()
}
