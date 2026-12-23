---
section: Fixed
---

- A subagent asked to use a model that is not available (not installed, too old a llama.cpp, stopped, or switched off) now fails with the model, the reason and the available models, so the delegating agent can choose again; before, the task could be routed to another model, a hosted one included. The same holds for a model named in an agent file, which is no longer passed over when the task requires something it lacks. `imperium config set` lets an agent narrow a task-scope setting again.
