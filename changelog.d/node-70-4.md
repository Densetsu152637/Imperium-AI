---
section: Changed
---

- Web search defaults to local search: SearXNG, run by Imperium on this computer. It searches once
  you installed it, from Settings, Web and browser or with `imperium search local install`. Both show
  every download, its source and the licence first, and nothing is downloaded before you approve
  it. A provider you chose, and `web.search = "none"`, stay as they are.
- New settings `web.local.engines`, `web.local.safe_search`, `web.local.timeout_s` and
  `web.local.idle_stop_s`. Changes to them and to the search provider need no restart.
- An engine that blocks local search is paused until its time is over, also across restarts;
  Settings and `imperium search local status` say which one, why and until when.
- Web settings stay yours alone to change. A refused change (from an agent, a mod or a paired phone)
  now has the code of other settings that widen what agents may do, `-32005`, for all of them.
