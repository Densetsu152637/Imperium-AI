---
section: Changed
---

- While the background service runs, `imperium runtime install|update|use|vllm|ncm use` and `imperium search install|update|use|remove` are refused when Imperium cannot tell whether a command runs for one of its agents; run them from a normal terminal window or in the app. With no service running they go on, and the caller is named as unknown.
