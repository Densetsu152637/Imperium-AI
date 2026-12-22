---
section: Changed
---

- Every release train node PR, security changes included, runs the same fast checks, because the
  train's own PR into `experimental` or `main` runs and gates the full Rust, deny, limits and sandbox
  jobs on Linux and Windows before anything leaves the train. A node PR that touches a sensitive path
  without the `security` label says in its CI summary that it needs a security review and a merge by hand.
- Temporary merge-train branches run full hosted CI on every push under `CI gate (staging)`.
- Changing a pull request's base branch re-runs CI and the bundle check, so one that leaves a release
  train is gated for its new base instead of keeping the train's light result.
