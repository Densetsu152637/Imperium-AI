---
section: Fixed
---

- A local model no longer thinks for minutes in one call. How long it may think follows the effort you
  choose: 1,024 tokens at low, 4,096 at medium, 8,192 at high and 16,384 at max. The setting
  `runtime.llamacpp.max_thinking_tokens` is the number at medium and scales the others (0 for no limit).
  At the limit, or when the reasoning goes round in circles, the call is sent once more with thinking
  off and goes on from the work so far. It never limits an agent's steps, and the answer keeps its own
  room. Low effort now thinks briefly instead of not at all. Summaries, titles, the auto-mode classifier and other side calls of a
  local model run without thinking (LOCAL-THINK).
- Ratio profiles on a local model ask for the model's reply limit instead of its whole context, so
  reviewers run side by side; a longer answer goes on in another call. A profile's `effort` and
  `thinking` now reach the model (without them, a local model has the session's effort), and the session says when a profile is checking the answer.
