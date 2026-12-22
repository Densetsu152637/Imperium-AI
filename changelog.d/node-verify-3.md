---
section: Added
---

- Kani proofs for the command screen's form readers: on every short input they do not panic, find
  nested carets and alias names exactly, and let a path through only inside the working folder. A
  separate CI job runs them on Linux, checks that none is vacuous and that each fails on a mutant of
  its function (VERIFY/3).
