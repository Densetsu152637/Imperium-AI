---
section: Fixed
---

- With task scopes on, a required rule loaded inside a task that had ended could leave the conversation at a compaction while the write gate still counted it as loaded. Such a rule is now kept, and any reference that does leave the conversation is asked for again before the next write or command.
