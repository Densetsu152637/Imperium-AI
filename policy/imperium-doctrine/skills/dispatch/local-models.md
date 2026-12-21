# Local models

Role: root. Lane: claude. Load when: a local model might serve a leaf assignment, or the user asks to set one up.

A local tier exists only when both hold: an MCP harness that runs local models is connected, and the user's [local models file](${CLAUDE_PLUGIN_ROOT}/local-paths/local-models.md) names an approved model. Without either, there is no local tier and hosted tiers apply as usual. Imperium is one such harness: its `mcp-serve` tools `recommend_models`, `download_model` and `start_session` (with a local model) cover selection, download and runs; any harness with equivalent tools works.

- Eligibility: read-only, low-risk text work that would otherwise go to Economy under [tier selection](${CLAUDE_PLUGIN_ROOT}/skills/dispatch/model-and-effort.md#tier-selection): extraction, summarizing supplied text, classification, reformatting, first-pass search of supplied files. Never edits, commits, external effects, security judgments, critic gates, or a result that decides acceptance without a hosted check.
- Output: ask for a fixed schema (JSON or a fixed table) and check the answer against the schema and its source before use.
- Fallback: when the harness is unavailable, the run times out, the schema check fails or the result is poor, redo the assignment once at Economy. Do not retry the local model in a loop.
- Local-first preference (off unless the user or the local models file sets it): when set, give a task to the local tier whenever the local model can finish it, and queue it rather than reroute it to a hosted tier when the local runtime is busy. Before dispatching to a hosted tier, state in one line why the local model cannot finish the task. Unused weekly hosted quota that is about to lapse is the exception: hosted leaves may then run beyond their usual cap.
- Hardware, environment and permissions: the core rules are in the [agent pool](${CLAUDE_PLUGIN_ROOT}/skills/dispatch/pool.md#local-agents); Claude Code controls: [host adapters](${CLAUDE_PLUGIN_ROOT}/guides/host-adapters.md#local-model-agents-claude-lane).
- Accounting: record local runs apart from hosted usage (model, task, duration, fallback taken) under [usage accounting](${CLAUDE_PLUGIN_ROOT}/skills/dispatch/usage.md); they are not hosted token usage and use no plan window.
- Setup: dispatch `doctrine:model-scout` to probe the hardware, rank candidate models and benchmark them. Every download needs the user's approval with its size, and the chosen model is written to the local models file only when the user asks.

## Shepherding a local session

- The `shepherd-local` workflow ([workflow scripts](${CLAUDE_PLUGIN_ROOT}/guides/workflow-scripts.md)) drives a local session root started to its next permission request, question or end, then verifies its git claim and releases the leases. It is escalate-only for now: the `answer-guard` hook denies a subagent's `allow` unless code verifies it, and no verifiable source exists yet, so every request returns to root as `escalated`, and root vets and answers it ([agent pool](${CLAUDE_PLUGIN_ROOT}/skills/dispatch/pool.md#local-agents)).
- Owner scope for any future auto-allow: only plain file reads and writes whose every path resolves, links, case and short names followed, inside the session's own environment folders. `scripts/shepherd/classify.mjs` decides that in code and is tested; the `answer-guard` hook already runs it on the daemon's own record of a request; it passes a subagent's `allow` only when that record exists and classifies as confined, which needs Imperium puts structured arguments in `permission_requested`. Never a model's judgement.

## Sizing before a load

Size every candidate before its first load, from the model's own numbers and the free memory the hardware probe reports now. A load that does not fit fails late or swaps to system RAM, which is far slower.

- Weights: parameter count times bits per weight, divided by eight, gives bytes. For a quantized file, the size on the model listing is the better input, because quantization formats carry scale data beyond the nominal bits.
- KV cache, per sequence: two (keys and values) times layers times KV heads times head dimension times context length times bytes per element. Use the KV head count, not the attention head count; grouped-query models keep far fewer. Bytes per element is 2 for a 16-bit cache and about 1 for an 8-bit cache. Multiply by the number of concurrent sequences.
- Overhead: runtime buffers, scratch for the compute graph and the device context. Reserve the larger of about one GiB or 10 percent of the total, unless the runtime reports its own figure.
- Fit: weights plus KV cache plus overhead must stay under the memory free at load time, with headroom for other holders. Count VRAM only for GPU placement. If the total does not fit, shorten the context, quantize the KV cache, pick a smaller quantization, or pick a smaller model, in that order.
- Record the inputs (parameters, quantization, layers, KV heads, head dimension, context, cache type, concurrency, free memory) beside the result, so a later reader can redo the sum.
- Hold the `gpu` and `vram` leases for the load and the run, as in [shared hardware tests](${CLAUDE_PLUGIN_ROOT}/skills/ci-and-hardware/SKILL.md#shared-hardware-tests). Release them when the run ends.
- After the first load, compare the measured memory with the estimate and note any gap in the local run record under [usage accounting](${CLAUDE_PLUGIN_ROOT}/skills/dispatch/usage.md). Treat a gap above about 20 percent as a reason to refine the overhead default.
