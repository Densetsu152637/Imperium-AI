---
section: Added
---

- With `harness.peer_board` set (it is 0, off, by default), an agent on a local model can give one task to
  several agents at once with `run_board`. Each runs on its own slot, they post to one shared board and read
  each other's posts, and nobody manages them. A run larger than the slots the runtime grants is refused.
  Every post and read is in the session history, and each run reports its silent-agent rate.
