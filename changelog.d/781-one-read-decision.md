---
section: Fixed
---

- A built-in file read at its turn, a read run ahead and the lines an edit's result shows now
  make their permission checks in one function, so a rule added there holds for all three.
  Ordinary reads are decided as before (#781).
