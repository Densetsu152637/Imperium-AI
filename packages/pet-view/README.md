# @imperium/pet-view

Drawing and timing for the daemon's pet, shared by the phone app (and later the Nursery). It has no
DOM, Tauri, React or daemon dependency; the canvas is a two-method interface.

- `frameAt(durations, looping, sinceMs, nowMs)` is the frame clock (a loop wraps, a one-shot holds
  its last frame and reports `finished`). Its cases match `frame_at` in `imperium-pets`.
- `clockOffset(state, receivedAtMs)` and `frameForState(state, receivedAtMs, localNowMs)` evaluate
  the clock at the daemon's time using `now_unix_ms`; without it the animation starts at receipt.
- `cropRect(strip, frame)` and `draw(ctx, strip, frame, scale)` crop one cell and draw it with
  smoothing off.
- `StripCache` keeps decoded strips by `(pet_id, animation)`, least recently used out.
- `reducedMotion(prefers, index)` is the first-frame rule for `prefers-reduced-motion`.

Docs impact: none beyond this file; the phone line in docs/16 belongs to P9/P2.
