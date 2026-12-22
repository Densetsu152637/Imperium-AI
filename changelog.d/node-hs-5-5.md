---
section: Added
---

- Windows has a throwaway sandbox: `imperium sandbox exec` runs a program in an AppContainer at Low
  integrity, in a copy of the folder that only that run can open. It cannot read the user's files or
  the Credential Manager, open other processes or reach the network. A tool chain installed for one
  user (Python, say) has to be opened to the sandbox once; the refusal shows the command. Headless
  runs on Windows do not use it yet: their commands are still refused.
