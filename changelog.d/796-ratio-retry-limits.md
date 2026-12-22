---
section: Fixed
---

- In a Ratio turn, the second request after an empty answer now counts against the turn's limits (the session budget, the program's limits on model calls, tokens and cost, and `agents.max_steps`), is not sent when one of them leaves no room for it, happens at most once per turn, and its tokens and cost are part of the usage the program sees (#796).
