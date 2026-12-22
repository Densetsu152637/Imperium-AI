---
section: Security
---

- Code mode on Windows no longer starts after a restart when a file in Imperium's folders failed its
  confinement check: a folder counts as checked only once everything in it passed, so folders set
  by an earlier release are checked once more. A data folder that is a link is checked behind the
  link, a file with no access list counts as open, and the worker refuses a job object that lacks
  the limits of the daemon's launch.
- Code mode workers on Windows can no longer open each other: a program that escaped the interpreter
  could take over another session's worker and call tools with that session's permissions.
