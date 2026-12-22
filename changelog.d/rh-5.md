---
section: Added
---

- `imperium run` takes `--subagent-harness` (and `--force-subagent-harness`) to choose the Ratio
  harness of a run's subagents, `--ratio-tape-mode lenient` (a request that differs from the tape is
  made live and its key listed) and `full` (a digest of every output too), and
  `--flag ratio.steps`, `ratio.heap_mb` and `ratio.call_depth`, which only lower a limit.
- `ratio.trust` applies to runs: with `ask`, a package of your own that has trust sites runs only with
  `--flag ratio.trust=allow` or your configuration's `allow`.
- A run's JSON has `subagent_harness` and, under `ratio`, `scores`, `expectations`, `trust_sites`,
  `authored` and `tape`. A value labelled secret is shown by its digest only.
- `imperium harness replay <session> <turn>` and the `harnesses.replay` method run a recorded harness
  turn again from its tape with no live effect. The tapes of a session's 20 newest harness turns are
  kept with it.
