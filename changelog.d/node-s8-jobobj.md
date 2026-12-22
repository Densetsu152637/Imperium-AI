---
section: Security
---

- On Windows every command the daemon runs for an agent now starts in a Job Object the daemon owns, which its children cannot leave, and `imperium` uses it to tell an agent's command from yours: a process in the job is an agent's, and one outside it is yours only while every running daemon has its job.
