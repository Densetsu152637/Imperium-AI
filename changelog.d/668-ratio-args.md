---
section: Fixed
---

- With a Ratio profile, a tool call whose arguments are not valid JSON no longer ends the turn. The
  arguments are repaired as in Imperium's own loop, now including unescaped Windows backslashes. If
  that fails, the model gets an error, and the loop guard stops one that keeps sending such calls.
- Commands and paths with control characters are refused. On Windows this includes commands of
  several lines; join them with `&&`.
