---
section: Added
---

- Ratio profiles can use memory (`memory.search`, `read`, `remember`, `edit`, `forget`, `recall`, `propose`, `index`) and the session (`session.ask`, `request_approval`, `checkpoint`, `rewind_files`, `branch`, `start`, the plan and the session's facts). Permission rules on `ratio_approval`, `session_checkpoint`, `session_branch` and `session_rewind_files` apply to them; a rewind and `declassify` ask you every time.
- A memory marked `private: true` (or `, private` after a `Memory.md` section's type) is left out of prompts, and is a secret for Ratio profiles while `ratio.secrets.enabled` is on: only `memory.read`, `memory.search` and `memory.recall` read it, and no memory tool of the profile, its scripts or its subagents does.
- With `ratio.secrets.enabled`, a command that names a path of `ratio.secret_paths` asks every time and is refused in an unattended session.
