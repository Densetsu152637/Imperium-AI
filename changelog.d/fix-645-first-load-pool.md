---
section: Fixed
---

- A large local model no longer restarts several times on an agent's first calls: a model loaded soon after its pool was shrunk or unloaded starts at the size it needed (remembered for an hour from when it was given up or a call last needed it), a shrunk pool still loaded grows straight back to it, it is not restarted to move it to the GPU within a minute of a load, and a waiting call is told the restart is for growing or moving (#645).
