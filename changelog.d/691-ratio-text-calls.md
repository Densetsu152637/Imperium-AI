---
section: Fixed
---

- With a Ratio profile, a tool call that a local model writes as text runs, as in Imperium's own
  loop, and a call to a tool that does not exist is answered with the closest names.
- The loop guard stops a model that keeps calling tools that do not exist, whatever the names.
- A call to a tool that does not exist gets the same answer in a Ratio frame with a permission mode,
  rules or folders of its own, where it was reported as a refusal by the frame.
