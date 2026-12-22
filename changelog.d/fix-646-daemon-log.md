---
section: Fixed
---

- The background service writes its own log (`imperium-core.log` in its data folder) however it was started, reports at the next start that the previous run did not stop cleanly after a crash or kill, and logs a panic with its location (#646).
