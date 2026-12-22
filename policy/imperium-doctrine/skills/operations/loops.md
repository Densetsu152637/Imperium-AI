# Long-running loops

Role: shared. Lane: core. Load when: running repeated fix-and-check, retry or polling iterations.

Apply the [operations shared rules](${CLAUDE_PLUGIN_ROOT}/skills/operations/SKILL.md#shared-rules).

- Before the first iteration, state a boolean exit condition (for example "the suite exits 0") and an iteration cap. Stop at the cap and report.
- Keep a per-iteration ledger: iteration number, change made, check run, result and failure signature.
- Stop when the same failure signature appears in two iterations without a new hypothesis, and report it under [stalls and recovery](${CLAUDE_PLUGIN_ROOT}/skills/recovery/stalls.md).
- List the side effects the loop may cause (files, branches, services) before starting; any other side effect stops the loop.
- Poll with a wait between checks, not a tight loop, and prefer a completion notification where the host offers one.
- At every stop (exit, cap, failure or cancellation), apply [process cleanup](${CLAUDE_PLUGIN_ROOT}/AGENTS.md#process-cleanup).
