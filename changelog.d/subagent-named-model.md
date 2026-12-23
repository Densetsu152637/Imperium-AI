---
section: Fixed
---

- Work meant for a local model no longer goes to a hosted one unasked. A session on a local model stays local: a hosted model is used only when you chose it for that task (a matching routing rule, `knowledge_model`, `escalate`, an agent file) or switch the session to it; when no local model can take a task, it is refused with the reason. A session an agent starts takes the starting session's model, and one on an initiative turn the model you gave that agent.
- A named model that is not available now fails the task with the reason and the available models instead of routing it elsewhere, also for a model named in an agent file. A task confined to local models (by the call, a rule or a local `knowledge_model`) is refused rather than run on a hosted session model, and a failed local subagent is not retried on a hosted one unless your `escalate` list names it. `imperium config set` lets an agent narrow a task-scope setting again.
