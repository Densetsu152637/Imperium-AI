//! The agent's side of recall and of explicit tasks (see [`crate::scope_recall`]): the tools
//! `recall_scope`, `begin_task` and `end_task`. They are offered only with `harness.task_scope`
//! on; with it off this agent's list and conversation are what they were.

use super::*;
use crate::scope::{ScopeChange, ScopeEvent, ScopeId, ScopeKind};
use crate::scope_eject::clean_line;
use crate::scope_recall::{self, Reader, Recall, Selection};
use crate::scope_store::ScopeStore;

/// The longest task title kept.
const MAX_TASK_TITLE_CHARS: usize = 120;

impl Agent {
    /// The tools of task scopes, when they are this agent's: `recall_scope` always, and the
    /// `begin_task` / `end_task` pair for work without a plan.
    pub(super) fn scope_tool_specs(&self) -> Vec<ToolSpec> {
        if !self.scopes.enabled() {
            return Vec::new();
        }
        vec![recall_scope_spec(), begin_task_spec(), end_task_spec()]
    }

    /// `recall_scope`: one page of an ejected scope's material, read back from this session's
    /// store, framed as data, with each part's label; a part this model may not read is
    /// withheld, and the result says so.
    pub(super) fn recall_scope(&self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize, Default)]
        struct Range {
            #[serde(default)]
            offset: usize,
            #[serde(default)]
            limit: Option<usize>,
        }
        #[derive(Deserialize)]
        struct Args {
            id: serde_json::Value,
            #[serde(default)]
            part: Option<String>,
            #[serde(default)]
            range: Option<Range>,
        }
        let args: Args = parse(arguments)?;
        let id = scope_id(&args.id)?;
        let selection = Selection::parse(args.part.as_deref())?;
        let store = ScopeStore::at(self.shared.scopes_dir.clone());
        let stored = scope_recall::fetch(&store, id, self.scopes.scope(id))?;
        let summary = scope_recall::summary_of(&self.messages, id, self.scopes.index());
        let range = args.range.unwrap_or_default();
        let bound = spill::threshold_chars(
            self.expected_window(),
            self.shared.harness.result_spill_min_chars as usize,
        );
        scope_recall::render(
            &stored,
            &Recall {
                selection,
                offset: range.offset,
                limit: range.limit,
                bound,
                reader: Reader {
                    local: self.model.local,
                    spec: &self.model.spec,
                },
                summary: summary.as_deref(),
            },
        )
    }

    /// `begin_task`: opens an explicit scope at this point of the conversation; what the agent
    /// reads from here belongs to it.
    pub(super) fn begin_task(&mut self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            title: String,
        }
        let args: Args = parse(arguments)?;
        let title = clean_line(&args.title, MAX_TASK_TITLE_CHARS);
        if title.is_empty() {
            return Err("a task needs a title".into());
        }
        let at = self.messages.len();
        let changes = self.scopes.handle(
            &ScopeEvent::BeginTask {
                title: title.clone(),
            },
            at,
        );
        let opened = changes.iter().find_map(|change| match change {
            ScopeChange::Opened(id) => Some(*id),
            ScopeChange::Closed(_) => None,
        });
        match opened {
            Some(id) => Ok(format!(
                "task {id} begun: \"{title}\". What you read from now on belongs to it. When \
                 you call end_task, its tool results are summarised and moved out of the \
                 conversation (unless they are small), and recall_scope(id={id}) reads them back."
            )),
            None => Err(
                "no task was begun: a task may sit inside a plan step but no deeper, and a \
                 session begins a bounded number of them; end the open task first"
                    .into(),
            ),
        }
    }

    /// `end_task`: closes the innermost scope `begin_task` opened. Its results leave before the
    /// next model call, as a finished plan step's do.
    pub(super) fn end_task(&mut self, _arguments: &str) -> Result<String, String> {
        let open: Option<(ScopeId, String)> = self
            .scopes
            .open_scopes()
            .into_iter()
            .rev()
            .find(|scope| scope.kind == ScopeKind::Explicit)
            .map(|scope| (scope.id, scope.title));
        let Some((id, title)) = open else {
            return Err("no task is open: end_task closes the task begin_task began".into());
        };
        let at = self.messages.len();
        self.scopes.handle(&ScopeEvent::EndTask, at);
        Ok(format!(
            "task {id} ended: \"{title}\". Its tool results are summarised and moved out of the \
             conversation before your next step (unless they are small); recall_scope(id={id}) \
             reads them back."
        ))
    }
}

/// A scope id as a model may write it: a number, or a number in a string.
fn scope_id(value: &serde_json::Value) -> Result<ScopeId, String> {
    let parsed = match value {
        serde_json::Value::Number(number) => number
            .as_u64()
            .and_then(|number| ScopeId::try_from(number).ok()),
        serde_json::Value::String(text) => text.trim().parse::<ScopeId>().ok(),
        _ => None,
    };
    parsed
        .ok_or_else(|| "id is the number of a scope, as its summary or index line names it".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scope_id_is_a_number_or_a_number_in_a_string() {
        use serde_json::json;
        assert_eq!(scope_id(&json!(7)), Ok(7));
        assert_eq!(scope_id(&json!(" 12 ")), Ok(12));
        for bad in [
            json!(-1),
            json!(1.5),
            json!("x"),
            json!(null),
            json!(4_294_967_296u64),
        ] {
            assert!(scope_id(&bad).is_err(), "{bad}");
        }
    }
}
