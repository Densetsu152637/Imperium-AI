---
section: Fixed
---

- A compaction no longer loses the user's task on a small context: the user's requests stay word for word (up to 4,096 tokens, later corrections first), with the paths of the files read and changed and the plan, and loaded reference text gives way first and can be loaded again; a required reference that was left out holds writes and commands until then. A turn whose required references never fit ends and says so. When no useful summary fits, the session says so instead of going on without one (LOCAL-CTX).
- `harness.tool_loading` is `auto` by default: a model on this machine with a context of at most 65,536 tokens is offered the file and command tools and finds the others on demand. `on` and `off` work as before; an explicit `auto`, which was on for every model on this machine, is now off above 65,536 tokens (LOCAL-CTX).
- The `run_command` description and the system prompt say which shell runs the command, and that files are found and searched with `glob` and `grep` (LOCAL-CTX).
