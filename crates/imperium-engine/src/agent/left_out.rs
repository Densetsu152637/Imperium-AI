//! What an agent does about loaded reference text a compaction left out: it may be loaded again,
//! and what the workflow requires must be.

use super::*;
use crate::compact::kept;

impl Agent {
    /// After a compaction that left loaded reference text out: what it was may be loaded again,
    /// and a notice says so. A reference that is no longer in the conversation does not count as
    /// loaded, so the workflow gate asks again for a required one.
    pub(super) fn give_up(&mut self, references: &kept::References) {
        // The list of the other rules went with the messages, or may have.
        self.catalogue_given.store(false, Ordering::SeqCst);
        if references.dropped_skill {
            let loaded = lock(&self.shared.loaded_skills);
            lock(&self.skills_left_out).extend(
                loaded
                    .iter()
                    .filter(|(agent, _)| *agent == self.id)
                    .cloned(),
            );
        }
        if references.dropped_instructions {
            self.instructions = None;
        }
        // One loaded again since may still be among the kept messages.
        let pinned = compact::pinned_context(&self.messages, &self.spans, self.messages.len());
        let held = kept::held_references(&pinned);
        let gone: Vec<String> = references
            .dropped_references
            .iter()
            .filter(|name| !held.contains(&name.as_str()))
            .cloned()
            .collect();
        let again = self.forget_loaded(&gone);
        if again > 0 {
            self.emit(SessionEvent::Notice {
                message: format!(
                    "{again} of the workflow's required references did not fit beside the task; \
                     the agent has to load them again{}",
                    if self.shared.enforce == Enforce::RequiredBeforeAction {
                        " before it writes or runs commands"
                    } else {
                        ""
                    }
                ),
            });
        }
        if !references.dropped.is_empty() {
            self.emit(SessionEvent::Notice {
                message: format!(
                    "left {} loaded reference(s) out of the conversation to keep room for the task; \
                     the agent can load them again",
                    references.dropped.len()
                ),
            });
        }
    }

    /// `references` are no longer in the conversation: they do not count as loaded, and the ones
    /// the latest manifest requires hold the next write or command until they are loaded again.
    /// Returns how many of them those are.
    fn forget_loaded(&self, references: &[String]) -> usize {
        lock(&self.loaded).retain(|reference| !references.contains(reference));
        let required = lock(&self.required);
        let again: Vec<&String> = required
            .iter()
            .filter(|reference| references.contains(*reference))
            .collect();
        let mut unloaded = lock(&self.unloaded);
        for reference in &again {
            if !unloaded.contains(*reference) {
                unloaded.push((*reference).clone());
            }
        }
        again.len()
    }
}
