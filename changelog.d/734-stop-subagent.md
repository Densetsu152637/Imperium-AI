---
section: Fixed
---

- Stopping, archiving or deleting a session ends the work of its subagents at any depth, also when
  the turn that started them is over: their model calls are given up and their requests taken back.
  A session whose subagent still works is shown as working, and is not released as idle (#734).
