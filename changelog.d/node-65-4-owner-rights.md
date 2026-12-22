---
section: Security
---

- Confined processes on Windows (code mode workers, and the confined Python workers and their front)
  now carry an access list that states what their shared owner may do, reading the list and nothing
  more, instead of relying on Windows to refuse a confined process its owner's rights.
- Code mode on Windows is off until a restart when Imperium cannot start checking its folders after
  they moved, instead of relying on the check of the old place.
