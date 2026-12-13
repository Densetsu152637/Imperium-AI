# Plan: model browser, MCP harness model tools and harness completion

Revision: 2026-12-13 (revision 10: budget refresh does not restart loaded models; runtime overhead scales with context)

Goals:

- G1: the daemon can search the Hugging Face Hub (`models.hf_search`), rank candidates for this machine (`models.recommend`), remove a downloaded model (`models.remove`, only under `models.download_dir`), and reports free disk space for the download folder in `HardwareInfo`; `models.download` refuses with a clear error when the download exceeds free space (unit tests against a fake Hub via `HF_ENDPOINT`).
- G2: `imperium mcp-serve` serves model tools: `hardware_info`, `list_models` (models usable for `start_session`), `list_local_models`, `search_models`, `recommend_models`, `model_files`, `model_card`, `download_model`, `wait_for_download`, `cancel_download`, `remove_model`, `set_default_model`, `runtime_status` (tests in `crates/imperium-cli/tests/mcp_serve.rs`).
- G3: tools that spend bandwidth or disk (`download_model`, `remove_model`) are off unless `mcp-serve` is started with `--allow-models`, honour `models.local.enabled` (and say how to enable it when off), never expose the Hugging Face token, and return Hub metadata wrapped as untrusted data; a gated repo returns an error naming `imperium secret set huggingface` (tests).
- G4: harness completion: `create_environment` (name, folders, optional model), `read_session_file` / `list_session_files` (read-only, within the session's environment folders, through the existing `files.*` RPC), and `wait_for_turn` stops on MCP `notifications/cancelled`; docs/20's "Not built" list and Cancellation section agree with the code (tests).
- G6: for any GGUF variant, local or on the Hub, the daemon reports an estimated KV-cache size beside the weight size, for a chosen context length and KV cache type (f16, q8_0, q4_0), from the GGUF header (`gguf.rs`, `context.rs`); Hub files are read with an HTTP Range request of the header only, not downloaded (tests with the fake Hub).
- G7: the desktop titlebar's right-hand tool group (`titlebar-tools`, beside the other buttons that open modals) has a "Model browser" button opening a modal modelled on LM Studio's model search: a search box and filters (format, task, sort), a results list (repo, uploader, downloads, likes, updated, gated badge), and a detail pane with the model card (rendered as untrusted text), the list of quantization variants with weight size, KV-cache estimate at the selected context length and KV type, total and a fit badge (GPU / partial / CPU / too large), recommended variant marked, and Download with progress; downloads in progress are visible from the modal (component tests).
- G8: the Local Models panel is deprecated. A "Local models" button in the same right-hand tool group opens the existing model configuration dialog (`apps/desktop/src/models/ModelConfigDialog.tsx`, the one "reconfigure" opens) on its local tab, and the panel's remaining features (model folders, rescan, load/unload, remove, downloads in progress, runtime status) move into that dialog as a local-tab overview, so there is one model dialog, not two. The panel is removed from the panel registry, and layouts, the command palette, panel menu, tour and every caller that opened it open the dialog instead, without errors (tests, one per saved-layout source).
- G9: the hardware-aware runtime scheduler (docs/04 "Hardware awareness": hardware probe, memory calibration, planner, residency controller `crates/imperium-core/src/residency.rs`, elastic KV pools, arbiter in `crates/imperium-local/src/`), which already re-reads free VRAM on a timer, decides mixture-of-experts expert offload (llama.cpp `--n-cpu-moe N`) and KV-cache placement as part of its plan: when a model's weights plus its KV pool for the agents' context demand do not fit the GPU budget, the planner first offloads expert layers (fewest that fit; expert tensors `blk.<n>.ffn_*_exps` sized from the GGUF tensor table) before partial whole-layer offload or swapping other models out; when the pool grows past what fits, the controller restarts the model with more experts in RAM, and when demand falls it moves them back, under the existing swap limits and with a reason on every move (`model.residency`); dense models never get expert offload. A user setting `cpu_moe_layers` (Auto default, Off, or a fixed N) overrides it per model. `recommend` and `hf_files` report the fit `gpu_experts_in_ram` with the layer count; the model browser and local settings show it (tests: Qwen3-Coder-30B-A3B UD-Q4_K_XL on a 16 GiB GPU with a 64K pool and q8_0 KV plans expert layers in RAM with a context-aware runtime overhead (the count is reported, not fixed); growing the pool from 16K to 64K raises N and records the move's reason; a dense model never gets it).
- G5: docs/20 and docs/04 describe the new tools and methods; CI green on the PR.

Scope / non-goals: Hub search, ranking and removal in the daemon; MCP tools over them; the three harness gaps above. Not in scope: MCP resources/prompts, streamable HTTP, changing permission modes from the harness, desktop UI for search (the methods are usable by it later), a quality benchmark of models (ranking uses fit, size and quantization as the capability proxy).

Assumptions: base `origin/experimental` at `734611c4`, protocol minor 100. The settings-consolidation branch (PR #482) also bumps the protocol minor and edits `crates/imperium-protocol/src/lib.rs`, `snapshots/methods.txt` and `packages/protocol/src/generated/`; whichever PR merges second rebases and takes the next minor (mechanical conflict, root resolves).

Relevant paths: `crates/imperium-local/src/{hf.rs,suggest.rs,hardware.rs}`, `crates/imperium-protocol/src/methods/models.rs`, `crates/imperium-protocol/{src/lib.rs,snapshots/methods.txt}`, `packages/protocol/src/generated/`, `crates/imperium-core/src/{rpc/models.rs,downloads.rs,rpc/files.rs}`, `crates/imperium-cli/src/mcp_serve.rs` (+ new `mcp_serve/models.rs`), `crates/imperium-cli/tests/mcp_serve.rs`, `docs/{04-models-and-routing.md,20-claude-harness.md}`.

## Node table

| ID | Status | Depends on | Owner | Paths |
| -- | ------ | ---------- | ----- | ----- |
| M1 | pending | none | implementer | `crates/imperium-local/{Cargo.toml,src/hf.rs,src/suggest.rs,src/hardware.rs}`, `crates/imperium-core/src/rpc/files.rs` (new `files.list`), `crates/imperium-core/src/rpc.rs` (dispatch), `crates/imperium-protocol/**`, `packages/protocol/src/generated/**`, `crates/imperium-core/src/{rpc/models.rs,downloads.rs}`, their tests |
| M2 | pending | M1 | implementer | `crates/imperium-cli/src/{mcp_serve.rs,mcp_serve/**,main.rs or the mcp-serve args}`, `crates/imperium-cli/tests/mcp_serve.rs` |
| M3 | pending | M2 | implementer | `crates/imperium-cli/src/{mcp_serve.rs,mcp_serve/**}`, `crates/imperium-cli/tests/mcp_serve.rs`, `crates/imperium-core/src/rpc/files.rs` (read only unless a method is missing) |
| M5 | pending | M1 | implementer | `crates/imperium-local/src/{gguf.rs,context.rs,hf.rs}`, `crates/imperium-core/src/rpc/models.rs`, their tests (no protocol edits: M1 declares the KV fields) |
| M6 | pending | M1, M5 | desktop implementer | `apps/desktop/src/models/browser/**` (new), `apps/desktop/src/App.tsx` (button in `titlebar-tools` and modal mount), `apps/desktop/src/styles/**` as needed, their tests |
| M7 | pending | M6 | desktop implementer | `apps/desktop/src/models/{ModelConfigDialog.tsx,LocalForm.tsx,local/**}` (local-tab overview), `apps/desktop/src/panels/LocalModelsPanel.tsx` (removed), `apps/desktop/src/App.tsx`, `apps/desktop/src/commands/appCommands.ts`, `apps/desktop/src/tour/**`, `apps/desktop/src/layout/**` (panel registry, panel menu, saved-layout migration for project files, presets and the persisted global layout), their tests |
| M8a | pending | M5 | implementer | `crates/imperium-local/src/{backend.rs,planner.rs,suggest.rs,gguf.rs,hf.rs,context.rs,elastic.rs,arbiter.rs,residency.rs,supervisor.rs,calibration.rs}`, `crates/imperium-core/src/residency.rs`, `crates/imperium-protocol/src/methods/models.rs` (additive fields within 0.101), `packages/protocol/src/generated/**`, `crates/imperium-core/src/{downloads.rs,rpc/models.rs,local.rs}`, `crates/imperium-cli/src/mcp_serve/models.rs` (fit text), their tests |
| M8b | pending | M8a, M7 | desktop implementer | `apps/desktop/src/models/{LocalForm.tsx,browser/**,local/**}`, their tests |
| M4 | pending | M2, M3, M5, M7, M8a, M8b | implementer | `docs/{04-models-and-routing.md,20-claude-harness.md}` |

M2 and M3 both edit `mcp_serve.rs`, hence the edge. One implementer carries all four.

## Dependency graph

```mermaid
graph TD
  M1 --> M2
  M2 --> M3
  M2 --> M4
  M3 --> M4
  M1 --> M5
  M5 --> M6
  M6 --> M7
  M5 --> M4
  M7 --> M4
  M5 --> M8a
  M8a --> M8b
  M7 --> M8b
  M8a --> M4
  M8b --> M4
```

Ready set: M1. Critical path: M1, M2, M3, M4.

## Gate decisions (revision 2, binding)

- Protocol: one minor bump for this branch, all protocol, generated TS and `snapshots/methods.txt` changes in M1, including a new read-only `files.list {root, path?}` (M3 consumes it). If settings-consolidation (PR #482) merges first, rebase and take the next minor.
- Session files (M3): `list_session_files`/`read_session_file` work only for sessions this MCP connection started (track ids), confined to that session's environment folders (canonicalized, no symlink or junction escape), `max_bytes` default 256 KiB and hard cap 4 MiB; test that another session's files are refused.
- `models.remove` (M1): removes only models the daemon downloaded (record downloads in a manifest under the data folder at completion), canonicalizes and refuses symlink/junction escapes, refuses a loaded, default, in-use or still-downloading model; the MCP `remove_model` tool requires `confirm` echoing the repo and size returned by `list_local_models`.
- Disk (M1): enable the `sysinfo` disk feature in `crates/imperium-local/Cargo.toml`; measure the nearest existing ancestor of `download_dir`; subtract bytes still to come for running jobs and count existing `.part` bytes; refuse when the remaining need exceeds free space minus a 2 GiB margin.
- `hf_search`: `task` maps to `pipeline_tag`, `sort=trending` to `trendingScore`; Hub search has no sizes, so `recommend` fetches trees for at most 10 candidates, 3 at a time, and drops gated repos the token cannot download.
- `recommend` ranking: only instruct/chat models (tags or a chat template); fit first (a total-VRAM/RAM budget constructor beside `Budget::of`), then parameter count, then recency and downloads as tiebreaks; flag uploaders outside a known-publisher list; on Windows recommend GGUF only (safetensors fit is Linux/WSL2).
- G3: `download_model` takes `max_bytes` (default 40 GiB) and the MCP server allows one concurrent download.
- M2 adds `set_default_model` (`models.use`) and `runtime_status` (llama.cpp/vLLM availability and the install command to run), since a GGUF is useless without a runtime.

## Gate decisions (revision 4, binding)

- M1 declares every protocol field the later nodes fill, in its single bump: `kv_bytes: Option<u64>`, `kv_bytes_per_token: Option<{f16,q8_0,q4_0}>`, `kv_estimate: exact|estimate`, `kv_reason: Option<String>` on `hf_files` variants and `models.local` rows, and a new `models.hf_card {repo}` (model card text, capped at 64 KiB, returned as untrusted). M5 fills the KV fields without protocol edits.
- M5 header reading: `gguf::read` needs `Read + Seek` and skips arrays with `SeekFrom::Current`, so add a `RangeReader` that issues HTTP Range requests on demand (8 MiB chunks, total cap 64 MiB for vocab/merges arrays) and treats a seek past the cap as failure; when the server ignores Range (a 200 with the whole body), abort the body after the cap. Failure gives `kv_bytes = None` with `kv_reason`. Test a header larger than the first chunk.
- M5 accuracy: sliding-window and MLA attention are computed when the GGUF metadata names them (tests), otherwise estimated as full attention with `kv_estimate = estimate`, which the UI shows as "estimate". `config.json` without `head_dim` falls back to `hidden_size / num_attention_heads`.
- M6: the modal shows why downloads are disabled while `models.local.enabled` is off and offers the enable action (test).
- M7: the command palette entry (`appCommands.ts`), panel menu, tour steps and every `togglePanel("local-models")` caller open the modal (tests), and saved layouts from each source drop the panel without error (one test per source).

## Node M1: daemon methods

- Objective: `Hub::search` in `hf.rs` (`/api/models?search=&filter=<library>&sort=&limit=&expand[]=gguf&expand[]=safetensors&expand[]=gated`, honouring token and `HF_ENDPOINT`), exposed as `models.hf_search {query?, task?, library: gguf|safetensors, sort, limit}` returning repo, downloads, likes, gated, updated, tags and parameter count when known. `models.recommend {need: chat|code|vision|tools, limit}` ranks `hf_search` candidates plus the curated `[[models.suggestions]]` by fit (gpu > partial > cpu, using total VRAM/RAM budgets from `hardware.rs` and a KV-cache allowance for a stated context length), then parameter count as the capability proxy, then the quantization preference in `suggest.rs`; each result carries repo, variant/quant, size, fit, context assumed, reason. `models.remove {model}` unloads then deletes only a folder under `models.download_dir` (refuses anything else) and rescans. Add `download_dir_free_bytes` to `HardwareInfo` (sysinfo disks) and refuse `models.download` when the variant's size exceeds free space less a margin. Protocol minor bump, generated TS, snapshot.
- Acceptance checks: G1; unit tests with the fake Hub server pattern already in `hf.rs` (search parsing, gated flag, recommend ordering for a fixed hardware profile, remove refusal outside the download dir, disk-space refusal).
- Outcome:
- Handoff notes: one running job per repo stays; `onboarding::require_local_on` still gates downloads.

## Node M2: MCP model tools

- Objective: a `mcp_serve/models.rs` submodule registering the G2 tools over the M1 methods and the existing `models.local`, `models.hf_files`, `models.download`, `models.downloads`, `models.download_cancel`. `wait_for_download {job_id, timeout_s}` returns progress and final state, polling like `wait_for_turn` (cursor-free). `list_models` returns the model ids `start_session` accepts (model table plus local models). `--allow-models` flag on `mcp-serve`; without it the two spending tools return an error explaining the flag. Wrap Hub text (descriptions, tags) as untrusted, like other agent output.
- Acceptance checks: G2, G3; tests with a fake daemon or the existing harness test setup.
- Outcome:
- Handoff notes: never put the token in a result or error.

## Node M3: harness completion

- Objective: `create_environment {name, folders, model?}` over `environments.create`; `list_session_files {session_id, path?}` and `read_session_file {session_id, path, max_bytes}` over `files.*`, confined to the session's environment folders, output wrapped as untrusted; wire MCP `notifications/cancelled` so a running `wait_for_turn` returns early; reconcile docs/20's Cancellation section with "Not built".
- Acceptance checks: G4; tests.
- Outcome:
- Handoff notes:

## Node M5: KV-cache estimate

- Objective: a function from GGUF metadata (layers, `head_count_kv`, key/value head dims or embedding/heads, sliding-window layers when present) plus context length and KV type to bytes, reusing `context.rs`; a Hub variant's header is fetched with a Range request (grow the range until the metadata block parses, cap 16 MiB). Add `kv_bytes` (at the default context) and the metadata needed to recompute it client-side for other contexts (`kv_bytes_per_token` per KV type) to `hf_files` variants and `models.local` rows. Safetensors repos: compute from `config.json` (`num_hidden_layers`, `num_key_value_heads`, `head_dim`), fetched the same way.
- Acceptance checks: G6; tests against known models' metadata (a GQA model and a non-GQA model) with expected bytes.
- Outcome:
- Handoff notes: the fit badge uses weights + KV at the selected context + runtime overhead, the same budget as `recommend`.

## Node M6: model browser modal

- Objective: the G7 modal. Layout after LM Studio's search window: left results list, right detail pane, top filter bar; context-length slider and KV-type select in the variants table recompute KV and fit client-side from `kv_bytes_per_token`. Uses `models.hf_search`, `models.recommend` (a "Recommended for this machine" view when the search box is empty), `models.hf_files`, `models.download`, `models.downloads`, progress notifications. Original Imperium styling; no LM Studio assets or branding.
- Acceptance checks: G7; component tests with mocked protocol calls.
- Outcome:
- Handoff notes: model card text is untrusted: render as plain text or sanitized Markdown without HTML.

## Node M7: Local Models in the model configuration dialog, panel removal

- Objective: G8. Extend `ModelConfigDialog` with a local-tab overview page (selected when the dialog opens with `{ tab: "local" }` and no id) holding the panel's folders, rescan, load/unload, remove, download progress and runtime status, reusing the panel's pieces; add its titlebar button in the right-hand tool group beside the model browser's; delete `LocalModelsPanel` and its registry entry; route the command palette, panel menu, tour and `togglePanel("local-models")` callers to the dialog; migrate saved layouts.
- Acceptance checks: G8; tests.
- Outcome:
- Handoff notes: the model browser (M6) stays its own modal; the dialog can link to it ("Find more models").

## Node M8a: expert offload and KV placement in the hardware-aware runtime scheduler

- Objective: G9's backend inside the scheduler, not as a static launch option. (1) GGUF tensor table: expert bytes per layer (local files; Hub headers through the Range reader past the metadata, same cap). (2) Planner: `Footprint` gains `cpu_moe_layers`; the split order is all on GPU, then experts to RAM (fewest layers that fit weights minus offloaded experts plus `kv_bytes_per_token × pool_tokens` plus overhead), then the existing partial `-ngl` split; RAM must fit too. (3) Elastic pools and the residency controller: when a call needs a larger pool than the current split allows, plan a restart with more expert layers in RAM (a new `Reason`, e.g. `ExpertsToRam`) instead of refusing or evicting another model when that is cheaper; the pool governor's shrink moves experts back (`ExpertsToGpu`); both obey swap limits, `swap_gain`, never move a model in use, and are reported. (4) Arbiter: expert offload of the requesting model counts as a cheaper move than swapping out another model. (5) Backend launch passes `--n-cpu-moe N`. (5b) Calibration (`calibration.rs`) records measured footprints with the expert split, so its corrections apply per split. (6) User override `cpu_moe_layers: Auto | Off | N` in `LocalLaunchSettings` (additive within 0.101). (7) `recommend`/`hf_files` fit `gpu_experts_in_ram` with N, from the same planner. Header-layout cache (from the gate fix) stays in the downloads layer; it feeds the planner's inputs.
- Acceptance checks: G9 backend; planner unit tests (MoE vs dense, split order), residency/elastic tests (pool 16K to 64K raises N with reason; shrink lowers it; in-use model not restarted), tensor-table parsing including a Range header whose table starts past the first chunk.
- Outcome:
- Handoff notes: read docs/04 "Hardware awareness", `residency.rs`, `arbiter.rs`, `elastic.rs`, `context.rs`, `planner.rs`, `calibration.rs` and their tests first; when free VRAM moves (the controller's budget refresh), the same planner re-decides the split; extend their vocabulary rather than adding a parallel path.

## Node M8b: expert offload in the desktop

- Objective: G9's UI. The model browser's fit badge and variant table show "GPU + experts in RAM (N layers)" and use the backend's figures at the slider's context (the desktop's own fit helper gains the same rule, per the desktop gate's consistency fix); the local model settings (`LocalForm.tsx`) get the `cpu_moe_layers` control (Off / Auto / number) with its memory effect in the existing estimate table.
- Acceptance checks: G9 UI; tests.
- Outcome:
- Handoff notes:

## Node M4: documentation

- Objective: docs/20 (tool table, `--allow-models`, registration example) and docs/04 (search, recommend, remove, disk check).
- Acceptance checks: G5.
- Outcome:
- Handoff notes:
