---
section: Fixed
---

- Stopping a session now cancels every call it has open: a root turn run by a Ratio profile ends with
  its parallel branches, and a turn that waits for a local model's slot leaves the queue. Archiving or
  ending a session with a running turn, or one waiting on a permission, stops it first and takes the
  request back, with the approval card of an unattended run (STOP-LEAK, #626).
