---
section: Fixed
---

- A large local model no longer restarts several times on an agent's first calls: a model loaded soon after its pool was shrunk or unloaded starts at the size it needed, it is not restarted to move it to the GPU within a minute of a load, and a waiting call is told the restart is for growing or moving (#645).
