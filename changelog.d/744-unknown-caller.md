---
section: Changed
---

- While the background service runs, `imperium runtime install|update|use|vllm|ncm use` and `imperium search install|update|use|remove` are refused when Imperium cannot tell whether a command runs for one of its agents; run them from a normal terminal window or in the app. With no service running they go on, and the caller is named as unknown. `imperium config set` of a setting only you change follows the same rule. These commands are recorded with who ran them (`user`, `agent` or `unknown`) in `commands-by-caller.jsonl` in the data folder. The command line and the background service now judge a caller by the same rule: on Windows a program whose parent has exited is still yours when it is in no agent's job, one that a system service started for somebody else is not, and a background service started by an agent makes no grant that is yours alone. It is a guard, not a boundary.
