//! Ratio tools (`tool` declarations): harnesses of the program that its model calls as tools.
//!
//! Ratio decides which ones a `model.chat` offers, routes a reply's calls to them by name and
//! runs each as a child frame of the dispatching frame, which `open_frame` checks against
//! Imperium's own record of its parent. So a tool never holds more than its caller, and each
//! effect it makes passes the same checks as the caller's own. What is left to the host is here:
//! the specs go to the model beside the engine's, and a dispatch that comes with the results of
//! routed calls has them appended as they are, with nothing run for them.

use std::collections::BTreeMap;
use std::sync::Arc;

use ::ratio::frame::FrameCtx;
use ::ratio::host::{ChatRequest, HostError, RatioTool, ToolCall, ToolResult};
use imperium_api::ToolSpec;

use crate::ratio::RatioHost;

/// What the name of every Ratio tool starts with (`ratio__<package>__<tool>`).
const PREFIX: &str = "ratio__";

fn invalid(message: String) -> HostError {
    HostError::Invalid { message }
}

/// A Ratio tool as the model is offered it.
fn spec_of(tool: &RatioTool) -> Result<ToolSpec, HostError> {
    if !tool.name.starts_with(PREFIX) {
        return Err(invalid(format!(
            "`{}` is not the name of a Ratio tool",
            tool.name
        )));
    }
    let parameters = serde_json::from_str::<serde_json::Value>(&tool.parameters)
        .ok()
        .filter(serde_json::Value::is_object)
        .ok_or_else(|| {
            invalid(format!(
                "the parameter schema of the Ratio tool `{}` is not a JSON object",
                tool.name
            ))
        })?;
    Ok(ToolSpec {
        name: tool.name.to_string(),
        description: tool.description.to_string(),
        parameters,
    })
}

/// `engine`'s specs, then those of `tools`.
///
/// # Errors
///
/// `Invalid` for a name offered twice (a call to it would name two tools) and for a tool with a
/// name or schema no Ratio tool has.
fn offered(engine: Vec<ToolSpec>, tools: &[RatioTool]) -> Result<Vec<ToolSpec>, HostError> {
    tools.iter().try_fold(engine, |mut specs, tool| {
        let spec = spec_of(tool)?;
        if specs.iter().any(|s| s.name == spec.name) {
            return Err(invalid(format!(
                "two tools named `{}` would be offered to the model",
                spec.name
            )));
        }
        specs.push(spec);
        Ok(specs)
    })
}

/// The results a dispatch of `calls` came with, by the id of the call each answers.
///
/// # Errors
///
/// `Invalid` for a result of a call that is not in the dispatch or is not to a Ratio tool, and
/// for a second result of one call: an engine tool's result is only ever the engine's.
pub(super) fn answers(
    calls: &[ToolCall],
    answered: Vec<ToolResult>,
) -> Result<BTreeMap<Arc<str>, ToolResult>, HostError> {
    answered
        .into_iter()
        .try_fold(BTreeMap::new(), |mut by_id, result| {
            let routed = result.name.starts_with(PREFIX)
                && calls
                    .iter()
                    .any(|c| c.id == result.call_id && c.name == result.name);
            if !routed {
                return Err(invalid(format!(
                    "the dispatch carries a result for `{}`, which is no call of it to a Ratio \
                     tool",
                    result.call_id
                )));
            }
            let id = Arc::clone(&result.call_id);
            if by_id.insert(Arc::clone(&id), result).is_some() {
                return Err(invalid(format!("the call `{id}` is answered twice")));
            }
            Ok(by_id)
        })
}

impl RatioHost {
    /// The specs a `model.chat` sends: the engine's tools it may offer, then its Ratio tools. A
    /// Ratio tool runs in the interpreter, so it is offered where nothing could run the engine's.
    ///
    /// # Errors
    ///
    /// `Invalid`, as [`offered`]; no model is called.
    pub(in crate::ratio) fn offered_tools(
        &self,
        frame: &FrameCtx,
        req: &ChatRequest,
    ) -> Result<Vec<ToolSpec>, HostError> {
        offered(
            self.offered_specs(frame, req.tools.as_ref()),
            &req.ratio_tools,
        )
    }
}

#[cfg(test)]
mod tests {
    use ::ratio::host::Labelled;

    use super::*;

    fn tool(name: &str, parameters: &str) -> RatioTool {
        RatioTool {
            name: Arc::from(name),
            description: Arc::from(""),
            parameters: Arc::from(parameters),
        }
    }

    fn call(id: &str, name: &str) -> ToolCall {
        ToolCall::new(id, name, Labelled::plain("{}".to_owned()))
    }

    fn result(call: &ToolCall) -> ToolResult {
        ToolResult::ok(call, Labelled::plain("done".to_owned()))
    }

    #[test]
    fn a_name_is_offered_once_and_only_as_a_ratio_tool() {
        let look = tool("ratio__app__look", r#"{"type":"object"}"#);
        let specs = offered(Vec::new(), std::slice::from_ref(&look)).expect("offered");
        assert_eq!(specs[0].name, "ratio__app__look");
        assert!(offered(specs, std::slice::from_ref(&look)).is_err());
        assert!(offered(Vec::new(), &[tool("write_file", "{}")]).is_err());
        assert!(offered(Vec::new(), &[tool("ratio__app__look", "no json")]).is_err());
    }

    #[test]
    fn a_result_answers_only_a_ratio_tools_call_of_the_dispatch_and_once() {
        let ratio = call("a", "ratio__app__look");
        let engine = call("b", "write_file");
        let calls = [ratio.clone(), engine.clone()];
        let taken = answers(&calls, vec![result(&ratio)]).expect("taken");
        assert_eq!(taken.len(), 1);
        assert!(answers(&calls, vec![result(&engine)]).is_err());
        assert!(answers(&calls, vec![result(&call("c", "ratio__app__look"))]).is_err());
        assert!(answers(&calls, vec![result(&call("a", "ratio__app__other"))]).is_err());
        assert!(answers(&calls, vec![result(&ratio), result(&ratio)]).is_err());
    }
}
