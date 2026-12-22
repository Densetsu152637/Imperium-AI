---
section: Changed
---

- An administrator's SSH session on Windows stays refused for `imperium run --headless` with
  `--permission-mode full` or `accept_edits`, `--harness`, `--agent` and `--plugin-dir`, unless the
  daemon itself runs elevated: an ordinary daemon cannot rule out that an agent started the command
  (#687). Use the machine's own terminal, or log in as a standard user.
