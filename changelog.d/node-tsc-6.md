---
section: Added
---

- With task scopes on (`harness.task_scope`), you can pin a finished piece of work or a single tool result so that it stays in the conversation, through a compaction too (`scope.pin` and `scope.unpin`). What a later plan step depends on now stays until that step is done.
- The tool results that task scopes move out of a conversation are now closed to agents: no file tool reads or writes them in any permission mode, commands in the OS and container tiers cannot see them, and every stored file is signed. A file that was changed, copied from elsewhere, or signed with a lost key is read as untrusted text for local models only. Results stored before this version count as such files.
- A hosted model can no longer read the summary of finished work whose results only a local model may read.
