---
section: Fixed
---

- Installing the managed SearXNG downloads its pinned uv straight from the release's fixed address and checks it against the pinned SHA-256, so it no longer fails with "403 Forbidden" where GitHub's limit for requests without an account is used up. Where GitHub is still asked (the SearXNG source and llama.cpp builds), a refusal is asked again after the time it names, up to a minute, and otherwise the error says when to try again (#713).
