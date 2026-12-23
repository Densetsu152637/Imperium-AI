---
section: Changed
---

- A headless run works in a copy of the workspace that Imperium makes, on every system, unless it says `--sandbox none`, which now reads your folder but never writes to it. Where no sandbox backend exists yet (Windows, macOS), commands are still refused, and what the file tools change is reported but reaches your folder only with `--sandbox-apply`. A run on an environment copies the environment's first folder.
- A headless run's permission mode is at most `default`. `--permission-mode full` and `accept_edits` are lowered to it with a warning, and `session.control` cannot raise a running one above it, so a call that would ask is denied.
