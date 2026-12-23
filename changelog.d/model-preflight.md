---
section: Added
---

- A local model that the installed llama.cpp is too old for now says so before anything loads: its row names the build it needs and `imperium runtime update`, it is not offered or loaded, and it cannot be made the default. A default that stops being supported stays your setting: it is skipped with a notice, never for another model, until llama.cpp can run it (a default an earlier build had already cleared cannot be restored; choose it again). `imperium runtime status` lists such models. A failed load now returns the last lines the server printed, its command line and exit code are in the log without API keys, and a model whose experts stay in RAM reads `gpu (experts in RAM)`.
