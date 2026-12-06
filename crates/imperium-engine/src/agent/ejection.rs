//! The agent's side of ejection (see [`crate::scope_eject`]): before each model call, the tool
//! results of every closed scope that may go are stored whole, summarised and replaced by the
//! summary block and stubs. With `harness.task_scope` off nothing here runs.

use super::*;
use crate::scope::{ScopeId, ScopeKind, ScopeState};
use crate::scope_eject::{self, IndexLine, Summary, Verdict};
use crate::scope_store::{ScopeStore, StoredScope};

impl Agent {
    /// Ejects every closed scope that may go now. A failed summary leaves its scope whole and is
    /// tried again once the conversation has grown; a scope too small to be worth a summary, or
    /// one no available model may read, stays for good.
    pub(super) async fn eject_closed_scopes(&mut self) {
        if !self.scopes.enabled() || self.single_call || self.fork.is_some() {
            return;
        }
        let len = self.messages.len();
        let ready: Vec<ScopeId> = self
            .scopes
            .scopes()
            .iter()
            .filter(|scope| {
                scope.state == ScopeState::Closed && !self.scopes.is_held(scope.id, len)
            })
            .map(|scope| scope.id)
            .collect();
        for id in ready {
            self.eject_scope(id).await;
        }
    }

    async fn eject_scope(&mut self, id: ScopeId) {
        let Some(scope) = self.scopes.scope(id).cloned() else {
            return;
        };
        let tagged = self.scopes.tagged(id);
        if !scope_eject::eligible(&scope, &self.messages, &tagged) {
            return;
        }
        let subagent = matches!(scope.kind, ScopeKind::Subagent { .. });
        let material = scope_eject::material(&self.messages, &tagged, subagent, self.labelled != 0);
        // The summary is written by the agent's own model, when it may read the material.
        let own = self.model.clone();
        let model = match scope_eject::decide(&material, &scope.title, &[&own]) {
            Verdict::Keep => {
                self.scopes.hold(id, None);
                return;
            }
            Verdict::Refuse(message) => {
                self.scopes.hold(id, None);
                self.emit(SessionEvent::Notice { message });
                return;
            }
            Verdict::Summarise(model) => model.clone(),
        };
        let outcome = scope_eject::outcome(&scope, &self.plan_ids);
        let request = scope_eject::summary_request(
            &scope.title,
            &material.parts,
            scope_eject::SUMMARY_WORDS,
            scope_eject::material_chars(model.context_window),
        );
        let failure = match self.complete_summary(&model, &request).await {
            Ok(Ok(text)) => {
                self.replace_scope(&scope, &material, outcome, &text);
                return;
            }
            Ok(Err(error)) => Some(format!(
                "the results of the finished work \"{}\" stay in the conversation for now: \
                 {}: {error}",
                scope_eject::clean_line(&scope.title, 120),
                model.spec
            )),
            // The session was stopped: nothing to tell.
            Err(_) => None,
        };
        let len = self.messages.len();
        self.scopes
            .hold(id, Some(len + scope_eject::RETRY_AFTER_MESSAGES));
        if let Some(message) = failure {
            self.emit(SessionEvent::Notice { message });
        }
    }

    /// Stores `scope`'s `material` whole, then puts the summary block and stubs in place of its
    /// results. The store is written first, so a crash between the two leaves a stored copy and
    /// the conversation whole, never neither. A store that refuses (a link, the size cap) leaves
    /// the scope in the conversation, and the user is told.
    fn replace_scope(
        &mut self,
        scope: &crate::scope::Scope,
        material: &scope_eject::Material,
        outcome: &str,
        summary: &str,
    ) {
        let mut stored = scope.clone();
        stored.state = ScopeState::Ejected;
        let store = ScopeStore::at(self.shared.scopes_dir.clone());
        if let Err(error) = store.put(&StoredScope::new(&stored, material.parts.clone())) {
            self.scopes.hold(scope.id, None);
            self.emit(SessionEvent::Notice {
                message: format!(
                    "the results of the finished work \"{}\" stay in the conversation: they could \
                     not be stored ({error})",
                    scope_eject::clean_line(&scope.title, 120)
                ),
            });
            return;
        }
        let labels = material.labels();
        let block = scope_eject::summary_block(&Summary {
            id: scope.id,
            title: &scope.title,
            outcome,
            ejected_tokens: material.tokens(),
            labels: &labels,
            untrusted: material.untrusted(),
            text: summary,
            files: &material.files,
        });
        scope_eject::apply(&mut self.messages, &material.indices, &block, scope.id);
        for index in &material.indices {
            self.spans.remove(index);
        }
        self.scopes.set_state(scope.id, ScopeState::Ejected);
        self.scopes.record_index(IndexLine::new(
            scope.id,
            &scope.title,
            outcome,
            &scope_eject::clean_summary(summary),
        ));
        // The prompt changed from the first replaced result: the reported size no longer holds.
        self.last_reported = None;
        self.last_call = None;
        self.checkpoint();
    }

    /// The id a restored conversation's new scopes start above: the largest the store holds
    /// (an orphan an interrupted ejection left included) or the conversation names.
    pub(super) fn ejected_floor(&self) -> ScopeId {
        scope_eject::restored_floor(
            &self.messages,
            &ScopeStore::at(self.shared.scopes_dir.clone()),
        )
    }
}
