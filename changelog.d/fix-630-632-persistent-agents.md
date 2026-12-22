---
section: Fixed
---

- Persistent agents keep their title, pin and saved state across daemon restarts (#630).
- A persistent agent that cannot start now lists the reason (`start_error`) and is tried again when the model settings change, for example when `models.default` is set (#632).
