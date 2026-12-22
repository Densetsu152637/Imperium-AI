---
section: Fixed
---

- Windows: a long path (`\\?\`) with a letter outside ASCII right after a very short name no longer
  crashes the path check. It is judged like any other device path and asks. (#807)
