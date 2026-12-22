---
section: Added
---

- With `harness.task_scope` on (it is off by default), an agent can read finished work back with
  `recall_scope` and bound its own work with `begin_task` and `end_task`. A Ratio frame narrower than
  the session cannot recall, and a turn woken by review comments cannot begin or end a task.
