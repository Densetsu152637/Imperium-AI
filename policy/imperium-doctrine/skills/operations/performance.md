# Performance work

Role: shared. Lane: core. Load when: improving speed, memory or throughput, or claiming a performance gain.

Apply the [operations shared rules](${CLAUDE_PLUGIN_ROOT}/skills/operations/SKILL.md#shared-rules). This guide owns the measurement procedure; [coding performance](../coding/performance.md) owns what to look for in code (general wins, per-workload patterns, review findings).

1. Fix the metric (latency percentile, throughput, peak memory, startup time) and a representative workload before changing code.
2. Measure a repeated baseline (at least five runs, or the tool's statistical runner) and report the spread as the noise level.
3. Profile before forming a hypothesis; name the hot path from the profile, not from intuition.
4. Change one thing per measurement and re-run the same workload under [shared hardware tests](${CLAUDE_PLUGIN_ROOT}/skills/ci-and-hardware/SKILL.md#shared-hardware-tests), so other load does not skew the numbers.
5. Accept a change only when its delta exceeds the noise level and the tests are unchanged and green. Revert changes that do not.
6. Report the metric, workload, environment, baseline, result and noise for each accepted change.

## Profiling

- Choose the profiler for the question: a sampling profiler (low overhead, finds the hot path in an unmodified run) first; an instrumenting profiler or tracing only to attribute time inside a function the sample already named, because it distorts timing.
- Profile a release-like build with symbols, on the representative workload from step 1, not a toy input.
- Read a flame graph (or the profiler's top-down view) for the widest frames, and read the allocation profile for memory and garbage-collection cost; check wall time against CPU time to tell waiting (I/O, locks) from computing.
- Re-profile after each accepted change: the hot path moves, and a gain that vanishes in the profile was noise.
- Compare before and after under the same workload, build flags and hardware state; report the profile evidence with the delta.
