---
section: Changed
---

- Release train node PRs run fast checks, with full CI and manual merge for security changes. The
  train's own PR into `experimental` always runs the Rust, deny, limits and sandbox jobs on Linux and Windows.
- Temporary merge-train branches run full hosted CI on every push under `CI gate (staging)`.
