---
section: Added
---

- `imperium models tune <model>` finds the fastest server settings for a llama.cpp model that fit
  in memory and loads the model with them from then on. It can be cancelled, keeps what you set
  yourself, and is also offered in the Local models dialog, which shows when a model was tuned and
  by how much. `models.local.tuned_profiles = false` turns the use of tuned settings off.
