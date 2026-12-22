---
section: Security
---

- The check that decides whether the OS sandbox works on this machine now gives up after ten seconds instead of hanging the daemon's start, and with `isolation.os_backend = "landlock"` it checks Landlock itself rather than bubblewrap. Where Landlock is missing or fails, an unset `isolation.tier` resolves to `policy` with the reason in the session's notice.
- bubblewrap is now found in one way everywhere: a root-owned program at `/usr/bin/bwrap`, `/bin/bwrap` or `/usr/local/bin/bwrap`. The throwaway sandbox (`imperium sandbox exec`, headless runs) no longer looks on `PATH`; name a program elsewhere with `IMPERIUM_SANDBOX_BWRAP`.
