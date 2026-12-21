# Agent pool

Role: root. Lane: core. Load when: setting or re-checking the session cap, before each spawn, or when a spawn is denied for usage.

Usage-headroom cap and staging. Telemetry and control names: [host adapters](${CLAUDE_PLUGIN_ROOT}/guides/host-adapters.md#telemetry-and-usage).

## Cap

- Session cap: root sets one cap when it first delegates, re-checks it on root recovery and before each spawn, and states it in the routing checkpoint. An explicit user cap in chat wins and is used as given (state it); the rest of this section applies otherwise.
- Headroom `h` = 100 − the highest `percentUsed` across the usage windows that bind the models in use (five-hour, weekly, and the per-model weekly window of each model dispatched). A window absent from the telemetry counts as 0% used. Read the windows' time to reset as well.
- Peak `P` is 8 unless the user sets another in [`local-paths/plan.md`](${CLAUDE_PLUGIN_ROOT}/local-paths/plan.md) with a line `Subagent peak: N` (the file is optional and per-user).
- Floor `F` = `ceil(P / 4)`, a quarter of the peak (2 at the default `P` = 8): the taper never drops below it.
- Reserve `R` (percentage points) is what the running leaves still need to finish: the sum over running leaves of each one's estimated remaining cost, taken from the burn rate between two usage readings, or a default of 2 points per running leaf; at least 2.
- Cap, with `L` running leaves and `R` as above:
  - `h` ≥ 50: `P`.
  - `R` ≤ `h` < 50: `max(F, floor(F + (P − F) × (h − R) / (50 − R)))`, a linear taper from `P` at 50 down to `F` at `R`.
  - `h` < `R`: no new spawns, except one to finish a running node (its replacement, or the step it is blocked on).
  - No usable telemetry (unavailable, not applicable, CLI without the app): cap 2.
- Pace: besides headroom, root computes a pace budget so the binding window lasts to its reset: hourly budget = the binding window's remaining percent (100 − `percentUsed`) ÷ hours to its reset, floored at 0.5 h. Measured burn (percentage points per hour) comes from two usage readings at least 30 minutes apart; without two such readings, or when burn is 0 or negative (no pace limit), use the headroom cap alone. When burn exceeds budget, the cap is `max(F, floor(P × budget ÷ burn))` if that is below the headroom cap; at or under budget, the headroom cap applies. When the two caps differ, the lower wins; when two windows tie for binding, the one that resets later binds. Re-check pace at every milestone.
- Time to reset: when the binding window resets within 30 minutes, headroom about to lapse is worth spending, so use `h + 20` (at most 100) in the taper; never in `R`. A window resetting in days changes nothing.
- A binding weekly window at 95% or more (below 100%) also triggers the [end-of-week cleanup](${CLAUDE_PLUGIN_ROOT}/skills/dispatch/usage.md#end-of-week-cleanup) once per weekly period.
- The host usage gate remains the hard floor: where a spawn is denied for usage, the gate is closed whatever this cap says.
- The cap counts every running leaf; a shrinking cap never stops running leaves, it only withholds new spawns until the running count is below it. Excluded: root's review-gate critic (`doctrine:review-gates`) and local agents (next item).
- Local agents are not capped: a leaf that runs on a model served on this machine spends no plan usage, so it is neither counted against this cap nor capped by it. What bounds local agents is the machine: the runtime's free slots and memory, and the shared-hardware lock (`doctrine:ci-and-hardware`). Root still reviews and accepts their work as for any leaf.
- <a id="local-agents"></a>Local agent leases and environment: root acquires the `gpu` and `vram` leases (or `cpu` and `ram` for CPU inference) under [shared hardware tests](../ci-and-hardware/SKILL.md#shared-hardware-tests) before it starts a local agent, holds them for the whole run and releases them after the run ends, failure and cancellation included. It starts every local agent in the environment the user designates for local agents, never another.
- Local agent permissions: root vets each permission request from a local agent it started and answers it itself. It allows only what the brief's envelope covers (the paths and commands the brief assigns), denies everything else, and escalates to the user anything consequential: external effects, irreversible steps, secrets, or a change to a security boundary. Read-only briefs allow reads only. The mechanical fixer below can commit its scoped work. A pre-approved envelope passed at session start, where the harness supports one, only settles requests root would have allowed; it never widens the envelope, and the harness's safety floor and deny rules still apply.
- Local agent limits: an agent has no step cap; root watches it for repetition (the same calls and results) and steers or stops it, instead of restarting a capped agent with smaller pieces. Before starting one, check the free VRAM or memory against the model's need (the owner may be using the GPU); if short, queue the work and do not start. Treat a small local model's report as leads, and verify every locator, quoted line and claimed result before use.

Worked table, `P` = 8 (so `F` = 2), default `R` = max(2, 2 × `L`), no reset adjustment:

| `h` | `L` | `R` | Cap | Computation |
| --- | --- | --- | --- | ----------- |
| 80 | 3 | 6 | 8 | `h` ≥ 50 |
| 50 | 4 | 8 | 8 | `h` ≥ 50 |
| 40 | 2 | 4 | 6 | 2 + 6 × 36 / 46 = 6.70 |
| 30 | 4 | 8 | 5 | 2 + 6 × 22 / 42 = 5.14 |
| 20 | 5 | 10 | 3 | 2 + 6 × 10 / 40 = 3.50 |
| 15 | 0 | 2 | 3 | 2 + 6 × 13 / 48 = 3.63 |
| 12 | 5 | 10 | 2 | 2 + 6 × 2 / 40 = 2.30, floor `F` |
| 5 | 0 | 2 | 2 | 2 + 6 × 3 / 48 = 2.38, floor `F` |
| 9 | 5 | 10 | 0 | `h` < `R`: finish running nodes only |

## Local mechanical fixer

Until the local implementer trial is measured, the editing lane is limited to mechanical fixes. A local leaf may apply a fully specified, accepted fix of about ten changed lines or fewer when no other code-writing leaf is active in the repository:

- Give it the file and line, relevant excerpt, verbatim minimal fix, named check and an owned worktree. The local fixer occupies the repository's existing writer slot.
- Require an approved model with an eligible safety status, a host-supported scoped permission envelope for that leaf and a profile that receives Doctrine instructions. A model flagged by AUTO-NOABLIT is ineligible. If eligibility or support is unknown, use the hosted implementer.
- The fixer applies the exact change, runs the named check, commits locally and returns the result. Send scope changes and additional findings back to root. Frontier-trigger work stays hosted.
- Accept only with green tests and a hosted critic or validator reviewing the actual diff. Root handles integration and publication. A failed local attempt falls back once to the hosted tier.

## Staging and reuse

- Staging: root queues ready assignments and spawns while the running count is below the cap. When a leaf finishes, is stopped or is exhausted, its slot frees and root starts the next queued assignment. At the cap, wait for a completion notification; do not poll.
- Keep the pool full: whenever ready work exists, root always keeps the running count at the cap rather than holding slots back. Waiting on CI holds no slot: a PR or node whose only pending step is a CI run is not a running leaf, so its slot goes to the next ready assignment.
- Idle gaps: on every hand-back, before anything else, count running writers and dispatch the next ready assignment so the writer count does not fall below its cap while ready work exists. Keep a ready queue (nodes that are pending, whose dependencies are done and whose files do not overlap an open PR) in the checkpoint. A reused fixer in a review loop is a running writer, but a stretch of review and fix rounds that leaves no fresh writer still counts as an idle gap.
- Writer cap: running writing leaves (implementers) are capped within the pool cap at what verification can absorb, namely the machine build lock and CI concurrency. Default: at most 4 writers at once when their builds share one hardware lock. The remaining slots go to read-only work (critics, explorers, documenters). A writer cap never raises the pool cap. Lowering it below the writers already running withholds new writer spawns only; running writers finish.
- One writer per repository: by default at most one leaf that writes to a repository (for example an implementer, tester, fixing debugger, or CI or conflict fixer), local or hosted, runs in it at a time, unless the user sets another limit. Read-only leaves (critics, researchers, explorers) do not count. Parallelise writers across repositories; queue a second writer for the same repository behind the first, or give its work to the running writer.
- Prefer reusing a finished leaf for related follow-ups over a cold start; a feature's implementer is reused for that feature's follow-ups, except for a small fix on a large context (`doctrine:review-gates`, Fix routing; `doctrine:git-publication`, Feature PR lifecycle). An idle reusable leaf holds no slot; reuse takes one while it runs.
- Usage gate: beyond this cap, root applies no gate of its own beyond the host denying spawns. When a spawn is denied for usage, root tells the user once that the usage gate is closed, keeps the assignment queued, lets running leaves finish, and never works around the denial. Root resumes staging when spawns succeed again.
