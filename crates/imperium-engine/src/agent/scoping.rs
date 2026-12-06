//! The agent's side of task scopes: reading `update_plan` and subagent reports into the scope
//! book and tagging what the conversation takes in. Bookkeeping only; with `harness.task_scope`
//! off the book is disabled and every method here returns at once.

use imperium_api::ToolCall;
use imperium_protocol::session::{Plan, SessionEvent};

use super::Agent;
use crate::breakdown::Category;
use crate::plan::PlanIds;
use crate::scope::{self, PlanStepView, ScopeBook, ScopeChange, ScopeEvent, ScopeId};

impl Agent {
    /// The plan a tool call set, when it was an `update_plan` call that worked.
    pub(super) fn plan_set_by(call: &ToolCall, output: &str) -> Option<Plan> {
        crate::plan::plan_from_result(call, output)
    }

    /// Records the tool result just pushed (the last message). A plan update moves the scopes
    /// (its own result belongs to no scope, like the plan itself); anything else is tagged with
    /// the scope that is open.
    pub(super) fn scope_tool_result(&mut self, plan: Option<Plan>) {
        if !self.scopes.enabled() {
            return;
        }
        let at = self.messages.len();
        let Some(plan) = plan else {
            self.scopes.tag(at - 1);
            return;
        };
        let ingested = self.plan_ids.ingest(&plan);
        for (step, dependency) in ingested.dropped {
            self.emit(SessionEvent::Notice {
                message: format!(
                    "plan step \"{step}\" depends on \"{dependency}\", which is not a step: ignored"
                ),
            });
        }
        let event = ScopeEvent::PlanChanged(PlanStepView::of(&self.plan_ids));
        self.scopes.handle(&event, at);
    }

    /// Tags the parts of the user message at `index` that carry loaded context: manifests and
    /// recalled memories. The user's own text belongs to no scope.
    pub(super) fn scope_user_parts(&mut self, index: usize) {
        if !self.scopes.enabled() {
            return;
        }
        let parts: Vec<usize> = self
            .spans
            .get(&index)
            .map(|spans| {
                spans
                    .iter()
                    .enumerate()
                    .filter(|(_, (category, _))| {
                        matches!(category, Category::Manifest | Category::Memories)
                    })
                    .map(|(part, _)| part)
                    .collect()
            })
            .unwrap_or_default();
        for part in parts {
            self.scopes.tag_part(index, part);
        }
    }

    /// Tags every message from `first` on (instruction files loaded after a tool round).
    pub(super) fn scope_messages_from(&mut self, first: usize) {
        for index in first..self.messages.len() {
            self.scopes.tag(index);
        }
    }

    /// After `await_tasks` returned its reports as the last message: each subagent that
    /// finished gets a closed scope, and the message is tagged with the last of them.
    pub(super) fn scope_reports(&mut self) {
        let finished = std::mem::take(&mut self.finished_tasks);
        if !self.scopes.enabled() || finished.is_empty() {
            return;
        }
        let at = self.messages.len();
        let mut last: Option<ScopeId> = None;
        for task_id in finished {
            let title = format!("subagent {task_id}");
            let changes = self
                .scopes
                .handle(&ScopeEvent::SubagentFinished { task_id, title }, at);
            if let Some(ScopeChange::Opened(id)) = changes.first() {
                last = Some(*id);
            }
        }
        if let Some(id) = last {
            self.scopes.tag_with(at - 1, id);
        }
    }

    /// Rebuilds the ids and scopes of a restored conversation. Scopes that were open are not
    /// brought back; a plan step in progress gets a new scope starting here, with an id above
    /// every id the book and this agent's store hold. The scopes the store holds as ejected are
    /// the book's ejected ones, and the scope index is read back from the conversation's index
    /// and summary blocks for those scopes only.
    pub(super) fn restore_scopes(&mut self) {
        let enabled = self.scopes.enabled();
        self.plan_ids = PlanIds::replay(&self.messages, self.plan_ids.max_id());
        let (floor, ejected) = if enabled {
            (
                self.scopes
                    .last_id()
                    .max(self.ejected_floor())
                    .max(self.scope_journal_floor),
                self.scope_store().ejected_ids(),
            )
        } else {
            (self.scopes.last_id(), Default::default())
        };
        let index = if enabled {
            crate::scope_eject::index_from(&self.messages, &self.scope_agent(), &ejected)
        } else {
            Vec::new()
        };
        self.scopes = ScopeBook::restore(
            enabled,
            scope::default_policies(),
            &self.plan_ids,
            floor,
            ejected,
            self.messages.len(),
        );
        self.scopes.set_index(index);
    }
}
