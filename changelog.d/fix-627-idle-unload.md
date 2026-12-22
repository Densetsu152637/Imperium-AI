---
section: Fixed
---

- A local model no session uses any more (its sessions deleted or archived) now unloads after a minute by default and gives up its Hardware-Lock hold, so it no longer blocks loading another model. A model an open session has used stays for at least 15 minutes while idle, and still gives way to another model that needs the memory. `runtime.llamacpp.idle_unload_s` now defaults to 60 (#627).
