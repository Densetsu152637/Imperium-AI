---
section: Security
---

- The permission limit of a turn woken by review comments now holds across stops and restarts. A wake
  message still waiting when the daemon stops is removed with a notice, and a subagent that worked
  in such a turn can no longer be continued after the limit ends.
- Subagents started before this version do not record whether they were limited, so they cannot be
  continued either; start a new one instead.
