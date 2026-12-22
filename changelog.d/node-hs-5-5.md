---
section: Added
---

- The throwaway sandbox has a Windows backend, an AppContainer at Low integrity: a command cannot
  read the user's files or the Credential Manager, open other processes or reach the network, and
  works in a copy of the folder that only that run can open. Nothing runs commands in it yet:
  `imperium sandbox exec` and headless runs do not use it until its tests have passed on Windows.
