---
section: Changed
---

- With `isolation.tier` unset, the daemon now defaults to the `os` tier where the sandbox works
  (bubblewrap on Linux, `sandbox-exec` on macOS). On Windows, or when the probe fails, sessions run in
  `policy` and say why (session header, transcript, `imperium chat`, journal). Sessions on their own
  worktrees can commit inside the sandbox, and Settings shows the resolved tier.
