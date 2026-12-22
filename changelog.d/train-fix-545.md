---
section: Fixed
---

- The tests of headless runs, voice rules and scope summaries match the evaluation gate, the bundled
  voice rules and the `recall_scope` tool that this release adds.
- An agent's attempt to set `policy.voice_strength` is refused at once. Before, the user was asked
  first and the change was refused afterwards.
