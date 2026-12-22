---
section: Fixed
---

- Everything that waits for a session now ends when the session is archived or deleted: a scheduled
  run, an auto-fix wake whose subagent still works, a session a project agent started, and a question
  to a knowledge agent, which is cancelled. Deleting a session takes back its approval cards, as
  archiving does, and the calls of an unarchived session no longer count as auto-fix spending (#795).
- Archiving or deleting a session ends its foreground command in a remote runtime too, there as well
  as here. A background command that starts just after a stop is ended at once, and a question
  cancelled while the session is stopped ends without a resume (#764).
