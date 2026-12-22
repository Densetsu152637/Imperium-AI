---
section: Fixed
---

- Stopping, archiving or deleting a session ends the work of its subagents at any depth, also when
  the turn that started them is over: their model calls are given up, their requests taken back,
  and the calls left of an answer do not run (after a stop, not before the resume).
  A session whose subagent still works is shown as working, and is not released as idle (#734).
