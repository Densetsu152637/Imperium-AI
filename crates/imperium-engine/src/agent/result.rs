//! A subagent's structured result: reading the `doctrine-result/1` block its final message may
//! end with, asking again when the block is broken, and how the report carries it.

use imperium_protocol::subagent_result::{self, Extracted, SCHEMA_ID, SubagentResult};

use super::*;

/// How many times a missing or invalid block is asked for again before the task finishes
/// without a result.
const MAX_REPROMPTS: usize = 2;

/// Whether the text that started a subagent's work asks for the structured result by name. Only
/// then is a missing block asked for again; a broken block is always asked for again.
pub(super) fn requested(text: &str) -> bool {
    text.contains(SCHEMA_ID)
}

/// The valid result a finished message ends with, without asking for anything.
pub(super) fn parsed(text: &str) -> Option<SubagentResult> {
    match subagent_result::extract(text) {
        Extracted::Valid(result) => Some(*result),
        _ => None,
    }
}

/// What a re-prompt tells the subagent.
fn reprompt(problem: &str) -> String {
    format!(
        "Your final message must end with one fenced json block of the {SCHEMA_ID} schema: \
         schema, task_id, status (ready for review or blocked), verdicts (goal, pass, \
         evidence), commits, paths, next_action (action, owner) and lessons. {problem}. \
         Reply again with your report and the corrected block at its end."
    )
}

/// Reads the result from the subagent's final reply, asking for it again (at most twice) while
/// it is broken, or missing when `required`. Returns the parsed result, or `None` after a
/// notice when it never came. `outcome` ends as the last turn's reply, with every turn's usage.
pub(super) async fn settle(
    agent: &mut Agent,
    outcome: &mut TurnOutcome,
    required: bool,
) -> Option<SubagentResult> {
    let mut asked = 0;
    loop {
        let problem = match subagent_result::extract(&outcome.text) {
            Extracted::Valid(result) => return consistent(agent, *result, &outcome.text),
            Extracted::Absent if !required => return None,
            Extracted::Absent => "The message does not end with a json block".to_string(),
            Extracted::Invalid(problem) => problem,
        };
        // A paused or failed turn has nothing to correct.
        if outcome.paused || !outcome.ok {
            return None;
        }
        if asked == MAX_REPROMPTS || agent.single_call {
            agent.emit(SessionEvent::Notice {
                message: format!(
                    "{} finished without a valid {SCHEMA_ID} result: {problem}",
                    agent.id
                ),
            });
            return None;
        }
        asked += 1;
        let next = agent.run_turn(reprompt(&problem), None).await;
        *outcome = TurnOutcome {
            text: next.text,
            ok: next.ok,
            paused: next.paused,
            usage: add_usage(&outcome.usage, &next.usage),
            cost_usd: add_cost(outcome.cost_usd, next.cost_usd),
        };
    }
}

/// A harness worker's text contract (`Status: ready`, `partial` or `blocked`) and a block that
/// says `ready for review` cannot both hold: the text is what the worker's harness checked, so
/// the block is dropped with a notice.
fn consistent(agent: &Agent, result: SubagentResult, text: &str) -> Option<SubagentResult> {
    let said_ready = result.status == subagent_result::ResultStatus::ReadyForReview;
    let line = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("Status:"))
        .map(str::trim);
    if said_ready && matches!(line, Some("blocked" | "partial")) {
        agent.emit(SessionEvent::Notice {
            message: format!(
                "{}'s {SCHEMA_ID} result says ready for review but its report says Status: {}; \
                 the result is not carried",
                agent.id,
                line.unwrap_or_default()
            ),
        });
        return None;
    }
    Some(result)
}

/// The report as the delegator reads it from `await_tasks`: the text, then the parsed result.
pub(super) fn with_result(report: String, result: Option<&SubagentResult>) -> String {
    match result.and_then(|result| serde_json::to_string(result).ok()) {
        Some(json) => format!("{report}\n\nresult ({SCHEMA_ID}): {json}"),
        None => report,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_brief_naming_the_schema_requires_the_block() {
        assert!(requested("Fix it. End with a doctrine-result/1 block."));
        assert!(!requested("Fix it."));
    }

    #[test]
    fn the_reprompt_names_the_schema_and_the_problem() {
        let text = reprompt("`paths` is missing");
        assert!(text.contains(SCHEMA_ID) && text.contains("`paths` is missing"));
        assert!(!text.contains("  "));
    }

    #[test]
    fn a_result_is_appended_beside_the_text() {
        assert_eq!(with_result("done".into(), None), "done");
        let block = r#"{"schema":"doctrine-result/1","task_id":"t1","status":"blocked","verdicts":[{"goal":"g","pass":null,"evidence":""}],"commits":[],"paths":[],"next_action":{"action":"ask","owner":"user"},"lessons":[]}"#;
        let message = format!("```json\n{block}\n```");
        let Extracted::Valid(result) = subagent_result::extract(&message) else {
            panic!("a valid block");
        };
        let text = with_result("done".into(), Some(&result));
        assert!(text.starts_with("done\n\nresult (doctrine-result/1): {"));
        assert!(text.contains("\"status\":\"blocked\""));
    }
}
