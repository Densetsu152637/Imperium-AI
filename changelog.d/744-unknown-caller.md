---
section: Changed
---

- `imperium` and the background service refuse what only you may do (such as `imperium runtime install`, `imperium search install`, approving an ncm build or changing a setting that is yours alone) only when something shows that an agent is behind the call: the daemon's mark, a daemon above it, an agent's job or unit, a start by the Task Scheduler or the WMI host, or, for rights the background service gives, SSH. When nothing shows it but not everything can be checked, the call goes on and is recorded as `unknown`, not as yours. The installed desktop app passes a start by a system service. A background service started by an agent gives no such rights. On Windows such a command of the command line is also refused over SSH while the background service runs. Commands of the command line are recorded, not every call, with who ran them (`user`, `agent` or `unknown`) in `commands-by-caller.jsonl` in the data folder. It is a guard, not a boundary.
