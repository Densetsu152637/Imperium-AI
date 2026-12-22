---
section: Added
---

- A persistent agent can have its own model, chosen in its form from the same list as the composer
  (or with `model` in `environments.agent_create` and `agent_update`); its row shows the model it
  runs on. A change applies from the agent's next turn and keeps its conversation. An agent whose
  model cannot be used (removed, not downloaded, no key) is not started, with a reason naming the
  model, and is never run on the default instead.
