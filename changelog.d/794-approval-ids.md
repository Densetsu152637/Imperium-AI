---
section: Fixed
---

- Approval numbers no longer start again at 1 when the background service restarts: they count on, so an answer reaches only the request it was given for. An answer to a number from before the restart is refused with the reason, in the app, on the phone and in `imperium approvals`. After this update the numbers start at 10001 (#794).
