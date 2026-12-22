---
section: Fixed
---

- After the daemon restarts, a permission request or question never gets the id of an earlier one, so an answer on an old card cannot reach a new request. An answer to one from before the restart is refused with the reason, and the app closes the cards of a turn that failed (#709).
