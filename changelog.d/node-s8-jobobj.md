---
section: Security
---

- On Windows every command the daemon runs for an agent now starts in a Job Object the daemon owns, which its children join and cannot break away from, and `imperium` uses it to tell an agent's command from yours: a process in the job is an agent's, and one outside it is yours only while every running daemon has its job and its parents lead back to Windows Explorer or the top of the process tree. This is a guard, not a boundary: a command that sets out to can still start a program outside the job, through Windows Explorer or with one of your own programs named as its parent, and that program can pass as yours. If the daemon cannot make that Job Object, it refuses to run agents' commands.
