---
section: Changed
---

- A model on this machine with a context of at most 65,536 tokens is required to load only a short core of Imperium Doctrine's rules (every safety rule, at most 5,000 tokens); the other rules are named with when to load them, and words in a task no longer make it load files. `harness.workflow_core` is `auto`, `on` or `off`; larger contexts and hosted models are unchanged. A context too small for that core, under about 8,900 tokens, starts no turn and says why (LOCAL-CTX/2).
