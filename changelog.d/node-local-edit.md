---
section: Changed
---

- `edit_file` answers with the changed lines, numbered as `read_file` numbers them, instead of only
  `edited <path>`, so a model does not have to read the file again. Rewriting a file with
  `write_file` says how many lines changed. A file the agent may not read without asking shows
  no lines or count.
- When a local model ends a turn or a task without running anything that could write a file, the
  agent or MCP client that asked for the work is told that nothing able to write a file ran.
