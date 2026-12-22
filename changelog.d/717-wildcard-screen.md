---
section: Fixed
---

- In auto mode, a command with many wildcards in one word no longer stalls the command check: matching a file name now takes time in proportion to the pattern and name lengths, with the same matches as before (#717).
