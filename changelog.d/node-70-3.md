---
section: Added
---

- `web.search = "local"` (and `local` in `web.search_fallback`) searches through a SearXNG that the daemon runs on this computer. The first search starts it, it listens on loopback only, and it stops after 30 minutes without a search. Where it is not installed, `web_search` says so. The default provider is still `none`.
