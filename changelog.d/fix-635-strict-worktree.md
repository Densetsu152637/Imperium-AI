---
section: Fixed
---

- A worktree request that cannot be met no longer creates and then archives a session: `session.create` takes `worktree_strict`, which refuses first, and the MCP `start_session` with `worktree: true` sets it (#635).
