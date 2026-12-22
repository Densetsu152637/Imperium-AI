---
section: Added
---

- The daemon can store scheduled tasks made by a client (`schedules.create`, `schedules.update`,
  `schedules.enable`, `schedules.delete`), beside the `[[schedules]]` in your configuration. A task
  works in an environment, is limited to folders inside it, and can never have the `full` permission
  mode; one that names no mode is stored with `auto`. Only you can make or change one. **Stored tasks
  are kept but not started yet**; `[[schedules]]` run as before.
- `schedules.list` also shows stored tasks, and says where each schedule comes from (`origin`).
