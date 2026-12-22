---
section: Fixed
---

- A workflow pack whose manifest names a file it does not have is not used, and the reason names the
  manifest, the missing paths and the pack version.
- The bundled Doctrine is 0.17.1. `imperium pack list` shows the Doctrine version sessions use beside
  the newest installed one and warns when they differ.
- `scripts/pin-doctrine.sh` re-pins the bundled Doctrine in one command.
