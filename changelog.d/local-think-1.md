---
section: Fixed
---

- A local model no longer thinks for minutes in one call. `runtime.llamacpp.max_thinking_tokens` (4,096
  by default, 0 for no limit) bounds the thinking of each call: at the limit, or when the reasoning goes
  round in circles, the call is sent once more with thinking off and goes on from the work so far. It
  never limits an agent's steps. Summaries, titles, the auto-mode classifier and other side calls of a
  local model run without thinking (LOCAL-THINK).
- Ratio profiles on a local model ask for the model's reply limit instead of its whole context, so
  reviewers run side by side; a longer answer goes on in another call. A profile's `effort` and
  `thinking` now reach the model, and the session says when a profile is checking the answer.
