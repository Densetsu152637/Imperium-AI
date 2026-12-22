---
section: Fixed
---

- Ask and deny rules decide every call of the agent's own tools (subagents, sessions, memory,
  skills, plugins, `run_script`, the tool loaders) when it runs, as they do for every other tool: a
  rule added during a turn holds for the next call, for the model, a Ratio profile and a script
  (#791).
- A permission mode changed during a Ratio turn applies from the turn's next call. A mode that the
  profile itself sets for a part of its work still holds there: scripts and subagents, whose own
  calls it could not limit, are refused in that part, also when the session is in the same mode
  (#793).
