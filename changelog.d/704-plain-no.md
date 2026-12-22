---
section: Fixed
---

- After a plain No on an approval, no other call of that turn starts, also where the session's mode
  would run it without asking: the parallel calls a Ratio profile still has queued are dropped, and
  a running `run_script` program ends at its next call. A No with a comment still lets the turn go
  on (#704).
