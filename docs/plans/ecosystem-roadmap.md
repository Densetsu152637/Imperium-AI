# Plan: Imperium ecosystem roadmap

Revision: 2026-12-01, revision 4 (small-model improvements from Imperium-Research `docs/separating-reasoning-and-knowledge/` added to tracks 1 and 2; revision 3: Princeps last, the training hold decision; revision 2 added the track order and full item list; revision 1 at `7b6db6a7` was six
interleaved phases). Covers Ratio (the harness language), the Emperor, Consul and worker
harnesses, the Imperium app (Imperium-AI, including RatioHost), Imperium Cloud (Imperium-Cloud
and the app's client side), and Princeps (Imperium-Models and Imperium-Research). Imperium-Nursery
rides the app's releases.

Goals:

- Every remaining item of every track's own plan appears below once, with status, dependencies
  and source; checked by comparing each track's plan and open PRs against this file.
- Tracks are listed and prioritised in the owner's order: **Ratio, harnesses, app, cloud,
  Princeps**.
- Where an item in an earlier track cannot finish without work from a later track, that work is
  pulled forward into the earlier track and marked as such, so the order is never blocked by a
  later track.
- Every open owner decision is listed once, with the items it blocks.

Scope / non-goals: sequencing and status only. Stage content lives in each track's own plan,
which wins on conflict; this file is then corrected. No dates are promised; GPU-bound work
(Princeps) has estimates only.

Ordering rule: work is prioritised by track in the order above. A later track's item starts
before an earlier track finishes only when it is pulled forward, or when it uses no resource an
earlier track needs (for example Cloud service work, which shares no code with Ratio). Within a
track, rows are in dependency order.

Sources (statuses checked on 2026-12-01 against `origin` of each repository, not against plan
status headers, several of which lag merged code):

| Track | Plan of record |
| --- | --- |
| Ratio | Ratio `docs/plans/ratio-roadmap.md`, `spec/10-implementation.md` (stage table, wins), `spec/11-open-questions.md`, `docs/design/llm-control.md`, `docs/design/loops-and-vector-ops.md` |
| Harnesses | [harnesses/README.md](../../harnesses/README.md); Imperium-Research `docs/roadmap.md` R5, `docs/emperor-consul-harnesses/` |
| App | [roadmap](../12-roadmap.md) and the plans in this folder, chiefly [RatioHost](ratio-host.md) |
| Cloud | Imperium-Cloud `docs/plans/imperium-cloud.md`, `k1-design.md`, `remote-relay.md`; client side [imperium-cloud.md](imperium-cloud.md) |
| Princeps | [Princeps plan](princeps-local-model.md); Imperium-Research `docs/next-concept-modelling/plan.md` and R4; Imperium-Models `models/ncm/` |

Status words: **done**, **in progress** (merged part or open PR), **planned**, **blocked**,
**deferred**, **held** (track 5 work waiting for N-hold, even where a PR is already open).

## Summary

| # | Track | Done | Remaining, in short | Long pole |
| --- | --- | --- | --- | --- |
| 1 | Ratio | Stages 1 to 12, C, Ratio parts of 21 and 23; slices P0 to P2b, D4, F, Q2, T, R; v0.5.2 | Slices D, E, C, X, S; host API requests; stage L; joint review (24); 1.0 freeze; optional 27, 28 | Stage 24 waits on RatioHost |
| 2 | Harnesses | Designs, five packages pass `ratio check`, scripted tests, H2 overlay baseline, H1c set | Pin v0.5.2, #383, fix the H2 gate failure, run Emperor and workers for real, H1 to H6 and worker evals, R1 and R3 baselines, freeze and hand off prompts | RatioHost stages 2 to 7 and 13, sandbox and caps (pulled forward) |
| 3 | App | Phases 0 to 11 (9 to 11 in part); items 1 to 53, 56, 57, 60 | RatioHost remainder, caps, sandbox, permissions, browser, panes, editor, CAS, code mode, server package, search, signing, 1.0 | Joint review and 1.0 |
| 4 | Cloud | App C1 to C3; cloud K0 (part), K1.0, K1.A | K1.B to K1.D, K2 to K9, C4 to C7, relay R0 to R9, business and legal | Business and legal items gate the paid launch |
| 5 | Princeps | Speed gate, 20B-token data, SFT sets, `ncm-server`, app `ncm:` backend (#335) | Training crate, local tests, block tokenizer, 250M pretrain and fine-tune, evals, publish, 1B | One RTX 5080; starts only after tracks 1 to 4 are finished |

`main` in Imperium-AI trails `experimental` by about 390 commits, and the README still says no
application code exists; item A0 closes both.

## Track 1: Ratio

Nothing is pulled forward: Ratio's remaining work needs no later track except stage 24, which is
handled under [order conflicts](#order-conflicts).

| ID | Item | Scope | Status | Depends on |
| --- | --- | --- | --- | --- |
| R-D | Slice D: constrained decoding, typed taped `count_tokens` | `structured` and `logprobs` on the card, `GenOpts.decoding`; `HOST_API_VERSION` 4, TAPE 5, draft 0.35 | done: Ratio #42 (`4653bfd`) | Slice R (done). The app adapts to HOST_API 4 in RH-2, after R-REL |
| R-REL | Ratio release carrying HOST_API 4 (Slice D) | tag the next Ratio release (v0.6.0 or as the release process names it) so the host and harnesses can pin it; the owner creates or approves tags | planned | R-D (done) |
| R-API | Host API requests | (a) public prompt render function (RatioHost stage 2); (b) list a package's constant text values (O3: `--print-prompt`, Princeps hand-off); (c) a turn's full change set, so the final-diff gate in #383 sees command, subagent and MCP edits; (d) epoch in the seal domain | planned, not yet in Ratio's roadmap | none on the Ratio side |
| R-E | Slice E: scored suites (TS-4, TS-5) | the remainder after Slice T built the engine: full text reports, scorer-in-package refusal, conformance suites; no trait or tape change | in progress: Ratio #43 | Slice T (done). App side: RH-LC |
| R-C | Slice C: context budgets | `model.fit`, `prioritize`, the `fit` event; TAPE 6 | planned | R-D. App side: RH-LC (deterministic counts) |
| R-X | Slice X: dynamic few-shot examples | pools, selection, `select` event; TAPE 7; **verified pools**: an example enters a pool only with a passed check report, and clean ("nothing wrong") examples are allowed | planned | R-C. App side: RH-LC (`embed`) |
| R-G1 | Slice G: quote-checked extraction (`Quoted<T>`) | `{ value, quote }` mode for `model.extract` and `model.generate_as`; Ratio checks the quote is a whitespace-normalised substring of the input and drops or repairs a failing field | planned (new) | R-D |
| R-G2 | Slice G: `think.answer_from` and `Passage` | numbered passages in; `{ answer, cites, quotes }` or `insufficient` out, ids and quotes checked by Ratio; retrieved passages become capped priority sections under `model.fit` | planned (new) | R-G1, R-C |
| R-F | Slice F: `think.formalise` and `Computed<T>` | the model emits a typed formal object (expression, SQL, regex, constraint); a Ratio function or MCP solver evaluates it, structured errors go back for at most n repairs; a `Computed<T>` label that accept and `ok` gates can require | planned (new) | R-D; solver through `tools.mcp_call` (CAS server, item 62) or Ratio-local |
| R-NL | `think.needs_lookup` (slice R follow-up) | knowledge-gap probe from closed-book sample agreement (`think.uncertainty`) and optional `generate_rated` confidence; feeds `model.cascade` or a lookup | planned (new) | Slice R (done) |
| R-TC | Hard thinking cap on local backends | `budget_tokens` is ignored where a backend lacks it today; the host enforces the cap, or the default becomes `think.steps(visible: false)` with a step limit | planned (new) | R-C; RH-2 must carry the cap in its request seam (an RH-2 deliverable) |
| R-S | Slice S: `priority n` and `examples` sugar | syntax over C and X | planned | R-C, R-X |
| R-L | Stage L: `ratio lint` | style and suspicious-pattern rules, lint codes, conformance dir; includes a rule warning when a model-stated number or boolean feeds an accept decision without `Computed<T>` (R-F) | planned, scope not written | final grammar (after R-S); the language-ready notice (not recorded as sent) |
| R-24 | Stage 24: joint security review and hardening | independent review across Ratio and the host, fuzzing, limit tests, measured default limits; decides whether `ratio.enabled` defaults to true | blocked | RatioHost stages 1 to 13; runs as RH-14 |
| R-1.0 | Ratio 1.0 API freeze | freeze `HOST_API_VERSION`, `TAPE_VERSION`, `IR_VERSION` until 2.0 | planned | R-24 |
| R-27 | Stage 27 (optional): resume by replay | resume an entry from a tape | optional | pairs with RatioHost stage 16 |
| R-28 | Stage 28: harnesses from code mode | offered or authored harnesses at contained tier | blocked on Q9 (owner) and code mode's security review | code mode stage 4 |
| R-DEF | Deferred proposals PC-10 to PC-15 | prefix-cache hints, eager tools, a lint for independent sequential effects (PC-12), closure compilation, ropes, named semaphores | deferred; revisit triggers in `spec/11-open-questions.md` | various |

Housekeeping: Ratio's roadmap file (revision 2026-11-26) still shows stage 21 in review and lacks
slices D to S, R-API, v0.5.x and #39 to #41; refresh it with R-D.

## Track 2: Harnesses

Emperor, Consul and the workers Aedile, Apparitor and Quaestor live in Imperium-AI `harnesses/`
(moved by #367; pinned to Ratio v0.5.1). Consul alone runs headless today, through RatioHost stage
1, with no tools.

### Pulled forward from the app track

These app items are prerequisites of harness work and are done before any other app work.

| ID | Item | Scope | Status | Unblocks |
| --- | --- | --- | --- | --- |
| A0 | Consolidate and release | merge #386, #383, #373, #156, dependabot #344 and #345; promote `experimental` to `main` as 0.3.0 (RatioHost stage 2 starts after it) | planned | everything below |
| RH-2 | [RatioHost](ratio-host.md) stage 2: conversations | `Host::chat`, `main_system`, deadlines, request seam (`response_format`, `tool_choice`, logprobs), harness agents, native-loop re-baseline; adopt HOST_API 4 | planned | H-run, H1a/b; needs R-REL (which carries R-D) and R-API(a) |
| HS | [Headless sandbox](headless-sandbox.md) stages 2 to 4 | throwaway core, Linux bwrap, headless runs commands only in the sandbox | planned (stage 1 done, #375) | RH-3, unattended evals |
| CAP | [Resource caps](resource-caps.md) stages 2 and 3 | daemon cgroup, settings, capped script launcher, command caps | planned (stage 1 done, #337) | unattended evals at scale (R1, W-evals) |
| RH-3 | RatioHost stage 3: dispatch | dispatch on any conversation, `CallScope`, structured outcomes, drain clamps; milestone `--harness emperor` headless | planned | H1c, H4 |
| RH-4 | RatioHost stage 4: profiles and selection | `--harness`, `[harness]` and `[ratio]` settings, `--print-prompt --harness`, `harnesses.list`/`check`; carries the [Princeps](princeps-local-model.md) stage 4 profile mechanics if D-prof agrees | planned | H2b, H3, H-hand; needs R-API(b) |
| MODE | Chat and work modes (owner request 2026-12-01) | every session has a mode. **Chat** runs the built-in `native` harness (defined in the [RatioHost plan](ratio-host.md)): the model's default behaviour with no Ratio harness, but every MCP server, hook, tool, skill, plugin and permission rule the session would otherwise have. Because chat mode needs it, `native` stays selectable permanently rather than for one release after the default switch (RH-15's text changes accordingly, landing independently). **Work**: the selected harness profile drives the loop (Emperor root, Consul critic, workers). Switch per session (`--mode chat\|work`, `/mode`, a composer toggle), taking effect at the next turn and recorded in the journal; headless runs, schedules and environment agents state their mode. RH-15's default switch to `std:default` applies to work mode only. Work mode needs `ratio.enabled = true` (default false until RH-14) | planned (new) | RH-4 (harness selection and profiles); decision D-mode. RH-15 keeps `native` independently (its row) |
| RH-5 | RatioHost stage 5: headless eval surface | complete eval flags, `imperium harness replay`, `--ratio-tape-mode` | planned | H2b, all scored evals |
| RH-LC | App side of Ratio slices E, C and X (no RatioHost stage carries it yet) | `imperium run --suite --jobs --baseline`; deterministic token counts per text and model; `embed` through `POST /embeddings` | planned, **needs a RatioHost stage** | R-E, R-C, R-X; after RH-5 |
| SAMP | Per-call sampling from a harness | sampling settings per model call | requested, not confirmed; lands with RH-2 or RH-4 (inferred) | H6 |
| RH-6 | RatioHost stage 6: worker harnesses as subagents | per-subagent harness selection (item 58), `spawn_agent` `harness` argument, `@task` entries | planned | W-evals |
| RH-7 | RatioHost stage 7: memory and session built-ins (needs stage 3 and #373, which A0 merges) | `memory.propose` and session state for harnesses | planned | W2 |
| RH-13 | RatioHost stage 13: parity suite and built-in packages | parity suite on every PR; `std:consul_escalation` and the item 64 scenarios; depends on stages 5 and 6 | planned | H5, R-24 |

### Harness items

| ID | Item | Scope | Status | Depends on |
| --- | --- | --- | --- | --- |
| H-pin | Pin Ratio v0.5.2, then the R-REL release | `harnesses/RATIO_REV` | in progress: #386 (v0.5.2) | R-REL for the second pin |
| H-383 | Stop rules, improvement pass, final-diff gate, worker return contract | | in progress: #383 | R-API(c) for full gate coverage |
| H-test | Harness `test` blocks under `ratio test` | adopt Slice T | planned | H-pin |
| C1 | Consul: deterministic `reproduce` | `reproduce` caused 53 of the 92 H2 failures; its `Arithmetic` schema asks the model for `Float` operands (`consul/methods.ratio:221`). Ratio finds `a op b = c` with a regex, the model copies only quoted strings, and Ratio parses them with `text.parse_float`; other methods stay fail-closed | planned (new) | R-G1 (a local quote check suffices before it) |
| C2 | Consul: quote-anchored findings | a `quote` field on `RawFinding`; findings whose quote is not in the artifact are dropped; a `think.verify` pass per finding against its quote; absence defects go through the deterministic granularity check | planned (new) | R-G1 |
| H2-fix | Make Consul pass the H2 gate | first run (2026-11-30) failed: recall 0.52 to 0.55 against 0.80, false findings about 0.6 against 0.15, 38% of runs incomplete; fix `reproduce`, cut false findings, rerun with thinking on | planned | H-383, C1, C2 |
| H-run | Emperor and workers run in Imperium | loops need conversations and dispatch | blocked | RH-2, RH-3 |
| H1a/b | Emperor against `std:default` on pilot sets (72 and 135 items) | regression check | planned | RH-2, RH-3 |
| H1c | Emperor against stock on 64 delegation tasks | pass rate, tokens per pass | planned | RH-3, HS |
| H2b | Consul method ablation | one method removed at a time | planned | RH-4, RH-5 |
| H3 | Cost of sharing the model (`consul.model` override) | report | planned | H2-fix, RH-4 |
| H4 | Plan-gate delta reviews converge (90% or more) | target | planned | H1c |
| H5 | `std:consul_escalation` against `std:default` subagents | report | planned | RH-13 |
| H6 | Sampling settings against all-greedy | report, then adopt | planned | SAMP |
| C3 | Consul: agreement filter | sample each noisy model-pass method 3 times and keep acceptance-changing findings agreed by at least 2 of 3 (`think.self_consistency`); about 3x tokens, so only the methods H2b shows to be noisy | planned (new) | H2b |
| C4 | Consul: clean-artifact shots | about one H2 task in six is clean; add verified clean examples so Consul learns to report nothing | planned (new) | R-X (verified pools) |
| E1 | Emperor: typed goals and checks | `Goal { statement, check }` with a runnable check; the harness, not role text, decides the stop rule | planned (new) | RH-3 |
| E2 | Emperor: fact requests | plan steps carry `needs: [FactRequest]`; code dispatches `lookup` or `web_search` and injects numbered passages through `answer_from`; factual claims in final answers go through Consul grounding against the turn's tool results | planned (new) | R-G2, RH-3; item 69 (`lookup`, app track) or `web_search` until then |
| E3 | Emperor: closed-book guard | `needs_lookup` plus `model.cascade`, otherwise answer "unknown" | planned (new) | R-NL, RH-2 |
| W1 | Quaestor: solver setting | generalise the `calculator` setting to `solver` through `formalise` (CAS MCP), keeping the Ratio-local fallback | planned (new) | R-F, RH-6; item 62 for the CAS path (Ratio-local until then) |
| W2 | Aedile: best-of-N with the check as verifier, and lessons | after two failed `Check:` runs, fork and sample 3 candidate fixes with the check picking; on `ok`, `memory.propose` a `think.reflect` lesson | planned (new) | RH-6, RH-7 (pulled forward), isolated worktrees |
| W-sets | New worker eval sets | Apparitor scripted set; Quaestor audit set against the ledger (neither exists yet) | planned | none |
| W-evals | Worker evals: Aedile, Apparitor, Quaestor | per the worker-harnesses design | planned | RH-6, W-sets, CAP, W1, W2 |
| R1 | Research R1: broad out-of-the-box eval (the baseline Princeps must beat) | 100+ areas, arms `plain`, `rag`, `imperium`; sandbox-only headless commands | queued | HS, CAP, RH-5 |
| R3 | Research R3: smaller-model sweep | 1B, 500M, 100M, plus 2B and 4B | queued | R1 |
| H-freeze | Freeze prompts, tool sets and sampling | tag the frozen harness prompts with hashes against a pinned, released Ratio tag (not Ratio 1.0, so the freeze does not wait for the joint review) | planned | H1 to H6, W-evals |
| H-hand | Hand-off to Princeps | frozen system prompts with hashes, `<tools>` JSON, sampling settings, published and tagged in `harnesses/`; the hand-off is finished when the tag exists | planned, last harness item | H-freeze, RH-4 `--print-prompt` (interim: driver export) |

Housekeeping: Research R5 does not yet record #383, #386 or the H2 gate failure, and R2's table is
stale.

## Track 3: App

Items pulled into track 2 are not repeated. Foundations come first, because many later items reuse
their cap units, sandbox or permission seam.

### Foundations

| ID | Item | Scope | Status | Depends on |
| --- | --- | --- | --- | --- |
| 68 | [Resource caps](resource-caps.md) stages 4 to 8 | MCP, hooks, browser and daemon tools; local runtimes; watchdog, total cap, interface; terminals; review and enforcement for models | planned | CAP |
| HS-5 | [Headless sandbox](headless-sandbox.md) stages 5 to 7 | Windows AppContainer, macOS Seatbelt, container backend and network | planned | HS |
| PP | [Permissions with Claude Code parity](permissions-claude-parity.md) stages 0b to 9 | user-only settings, OS tier default, rule grammar, migration, precedence, repo trust, hook allows, allowances, modes, classifier v2, auto eval gate, desktop page, auto as default | in progress (stage 0 done: #356, #363, #366) | HS |

### RatioHost remainder (item 58) and escalation

| ID | Item | Status | Depends on |
| --- | --- | --- | --- |
| RH-8 to RH-10 | RatioHost stages 8 to 10: context and tool built-ins; floor and plugin gates; authored and offered harnesses | planned | RH-6 |
| RH-12 | RatioHost stage 12: security clients and the live view | planned | RH-4, RH-10 |
| RH-14 | Joint security review (Ratio stage 24, R-24) | blocked | RatioHost stages 1 to 13 |
| RH-15 | Remaining clients and the default switch to `std:default` (work mode only; `native` stays as chat mode permanently, so `ratio-host.md` stage 15 and the parity suite are revised; see MODE) | planned | RH-14, one release of opt-in use |
| RH-16 | Resume by replay (optional) | optional | R-27 |
| P-5 | [Princeps plan](princeps-local-model.md) stage 5: escalation hook point (rejection ledger, `agent_rejected`, `EscalationHook`, user-only binding) | planned | RH-4 |
| 64 | Consul escalation workflow (no plan file yet) | planned | RH-13, P-5 |

### Features in flight

| ID | Item | Remaining | Status | Depends on |
| --- | --- | --- | --- | --- |
| 54 | [PR card, auto-merge, review-comment fix](pr-card.md) | stage 9: conflicts, eval, docs, close-out | in progress (1 to 8 done) | none |
| 61 | [Reactive tool loading](reactive-tools.md) | stage 5: measure, switch `harness.tool_loading` to `auto` | in progress (1 to 4 done) | R2 pilot suites; a local model |
| 62 | [CAS MCP server](cas-mcp.md) | stages 4 to 8: Linux and macOS confinement, Windows confinement and broker, managed env and CLI, daemon wiring and e2e, Connectors UI | in progress (1 to 3 done) | 68 cap units |
| 65 | [Code mode](code-mode.md) | stages 2 to 6: tool, driver, dispatch; sessions and UI; security review; eval surface; measurement and `auto` default | in progress (1a to 1c done) | 61 stage 4 (done); 68 |
| 55 | [Terminal and file panes](terminal-file-panes.md) | stages 3 to 8: relay, browser-check harness, terminal panel, file roots, listing, viewer, tree, links and e2e | in progress (1, 2a, 2b done) | 68 stage 7 (terminal caps) |
| 63 | [Server package](server-package.md) | stages 2 to 11: secrets, Landlock, socket and SSH, TLS listener, pinned client, image and compose, CI job, GHCR, desktop to server, docs | in progress (stage 1 done; its refusals shipped in #327) | none |
| BR | [Browser like Claude's](browser-claude-parity.md) | stages 1 to 12: service, page model, input, screenshots, site grants, private-network proxy, guards, live pane, profiles, downloads, diagnostics, cookie import, alias removal | in progress (stage 0 done) | PP |
| PT | [Phone transport](phone-transport.md) | stages 2 to 4: TLS for network binds, history then deltas, Noise for the native app, retire the bearer token | in progress (stage 1 done) | stage 3 needs PHONE |

### Planned features

| ID | Item | Status | Depends on |
| --- | --- | --- | --- |
| 66 | [Text editor and Markdown presentation](text-editor.md), stages E1a to E15 | planned | 55 (Files panel, roots, relay); 68 for LSP processes |
| 70 | [Local SearXNG web search](local-searxng.md), stages 1 to 6 (and 2b, WSL2, if needed) | planned | 68 cap unit |
| 69 | Built-in reference MCP server (`lookup`; no plan file yet) | planned | 68; 61 at `auto`; licences (Wiktionary CC BY-SA); feeds Princeps fine-tuning traces |
| TSC | Task-scoped context (no plan yet) | planned | none |
| 11 | Sharing and sync ([design](../19-sharing-and-sync.md) only) | designed | none |
| 59 | Windows signing and per-machine install (no plan yet) | planned | owner chooses a signing service; also unblocks Windows marketplace approvals (item 51) |
| PHONE | Native phone app shell (Tauri mobile) | planned, no plan | none; PT stage 3 and relay R4 both need it |
| P9-10 | Rest of phases 9 and 10: pets in the TUI and phone, media sidecar and video | planned, no plans | PHONE for phone pets |
| LATER | Later candidates: fine-tuning plugin (Unsloth), shared team projects, a plugin registry | candidates | none |

### Small follow-ups inside implemented items

From the "remains to do" and "Next" sentences of the [roadmap](../12-roadmap.md):

- 5: drawn PDF pages; the composer chip for image descriptions. 4 and 34: more rebindable actions
  (push-to-talk key, panel toggles, session switching).
- Local context pool: shrink after sustained low fill, grow when other models leave, fill from
  llama-server metrics, wait reason in the desktop, hardware measurement of saved slots and compute
  buffers. 16 and 28: residency and Windows AMD and Intel probes on hardware; per-process GPU
  memory; a desktop action for vLLM setup.
- 7: merging branches back. 25: search tools and background commands on remote runtimes. 26:
  `[worktrees]` settings and a Worktrees pane. 29: a cost score weighing load latency; task
  deadlines.
- 30: desktop loader for trusted main-context mods (only after a stronger daemon check), more
  contribution points, an install dialog. 31: MCP prompts as slash commands, OAuth extras, pack
  signatures and desktop review, bridge resources and HTTP transport.
- 32: download list, cookie and blob downloads (mostly absorbed by BR). 35: project layout file.
  36: background processes in scratch folders. 38: initiative reading issues and PRs. 40:
  contextual tips, help menu. 42: streamed text and reconnection in `mcp-serve`. 43: automatic
  state updates, a separate rewrite model, state in the desktop. 45: acceptance measurement, phone
  access, fork streaming, `ask_agent` in `mcp-serve`. 48: desktop UI for agent files. 51:
  `git-subdir` marketplace sources.
- Roadmap hygiene: item 12 is fixed (its "bug" label is stale); item 4's "remains to do" is stale;
  54, 55, 61, 62 and 65 say "planned" but are part-built; item 19's training half is superseded by
  Princeps (track 5).

### Release

| ID | Item | Status | Depends on |
| --- | --- | --- | --- |
| 1.0 | Imperium 1.0: hardening, docs, signed installers, updater, the [success criteria](../01-vision.md#success-criteria-for-10) | in progress | RH-14, 59, foundations; one release per milestone keeps `main` current |

## Track 4: Cloud

Cloud service work shares no code with tracks 1 to 3, so it may run beside them under the ordering
rule. Its client stages (roadmap item 71) are listed here rather than in the app track.

| ID | Item | Status | Depends on |
| --- | --- | --- | --- |
| C4 | Client: model catalogue and picker (protocol 0.83) | in progress: #385 | C3 (done) |
| K0 | Repository and environments: staging project, TLS deploy, signed-tag production deploy | in progress (CI and scanning done) | O5, O15 |
| CI-bill | Hosted CI on the private repository (Actions billing, or a self-hosted runner) | blocked | owner |
| K1.B | Accounts, keys, Redis cache | in progress: Cloud #14 | K1.0 (done) |
| K1.C | Adapters and gateway | in progress: Cloud #12 | K1.0 |
| K1.D | Server, admin CLI, jobs, integration suite | planned, no owner yet | K1.A to K1.C |
| K1 | Private alpha: the C1 contract suite passes against the real service, with the owner's own provider key | in progress | K0, K1.D; the owner names one live route |
| K2 | Portal, device sign-in, passkeys | planned | K1; O6 |
| C5 | Client: usage, balance, signed local hard caps, currency | planned | C3, C4; K-side balance; O13 |
| K3 | Credits, relay subscription, webhooks (payments in test mode) | planned | K2; O3, O12 |
| K4 | Abuse controls | planned | K3 |
| K5 | Admin console | planned | K3 |
| C6 | Client: opt-in experience, disclosure, docs | planned | C5 |
| K6 | Observability and reconciliation | planned | K5 |
| K7 | More providers, caching, data-policy routing | planned | K4; O1, O8 |
| C7 | Client: staging smoke test | planned | C6, K3; staging (O5) |
| BIZ | Business and legal prerequisites (cloud plan section 4): provider terms, payments setup, tax, terms and privacy, fraud, margin display | open | owner and counsel |
| K8 | Launch gate: live payments and public sign-up | blocked | K6, K7, C7, BIZ, an external security review |
| K9 | Split the gateway out | planned, only when measured | K8 |
| R0 to R9 | Remote relay (`remote-relay.md`): Noise relay, service, daemon link, phone client, push, abuse controls, self-host, launch gate, direct path | planned | R0 needs R-O1; R1 needs K0, K2, K3; R2 needs R0, R1; R3 needs R0, the RPC gate audit (#363, merged; inferred), C2, C3; R4 needs R3 and the phone app shell (PHONE); R5 needs store accounts; R6 needs K5; R7 needs R3, R5, O1; R8 needs K8, R-O2, O17. Phone features over the relay follow R4 |

Housekeeping: the cloud plan's status header and the client plan's "C3 pending merge" are stale;
the cloud plan itself is still on Cloud PR #3.

## Track 5: Princeps

One local model: Princeps-Lite 250M (`princeps-lite-ncm-250m`, token baseline
`princeps-lite-tok-250m`), then Princeps at about 1B (`princeps-ncm-1b`, or the token baseline if it
wins). Nothing has been trained. Standing rules: all data is generated before training starts; one
model process at a time; training only when the machine is idle or the owner is away; bf16 full
precision, quantised after; no Claude-made data; DeepSeek teacher calls only in discounted hours;
no topic refusals in the base data layer.

**Princeps is last (owner decision, 2026-12-01).** No track 5 work starts, including preparation
that uses no GPU, until every item in tracks 1 to 4 is finished, the cloud platform included.
"Finished" means every row there is done except those marked optional, deferred, candidates, or
"only when measured" (R-27, R-28 while Q9 is open, R-DEF, RH-16, LATER, K9, relay R9). Every
other row blocks, including TSC, item 11, PHONE and P9-10. Every row in this track depends on
N-hold, whether or not its table says so, and its status is **held** until N-hold is met. This replaces the
2026-11-26 hold ("no NCM training until the harnesses are finished"). Work already open in
Imperium-Models (#42, #43) waits too.

### App prerequisites

| ID | Item | Status | Depends on |
| --- | --- | --- | --- |
| P-2a | [Princeps plan](princeps-local-model.md) stage 2a: user-built `ncm-server` (copy on approval, launch re-hash) | planned | stage 1 (done, #335); N-hold |
| P-6 | Princeps plan stage 6: eval wiring (`profile` and server `timings` in headless JSON) | planned | P-2a, RH-4; N-hold |

### Gates before pretraining

| ID | Item | Status | Depends on |
| --- | --- | --- | --- |
| N-hold | Start of track 5: every item in tracks 1 to 4 finished, the cloud platform included (owner decision 2026-12-01) | decided; waiting | tracks 1 to 4 |
| N-crate | Training crate (Burn autodiff on `ncm-model`): checkpointing, resume, evaluation during training, CI | planned, **no plan yet** | N-hold |
| N-42 | Land Imperium-Models #42 (speed backlog, hybrid reference, 1B configs, `train-memory`) and #43 (no topic refusals) | held | N-hold |
| N-3r | Regenerate 22 Emperor fine-tuning records with DeepSeek (off-peak) | waiting for the owner's go-ahead | N-hold |
| N-LT5-6 | Local test steps 5 and 6: hybrid reference implementation, speed gate on random weights | held (5 in #42; 6 run on synthetic acceptance) | N-hold |
| N-1B-fit | 1B `train-memory` fit check and 1B shapes in the speed gate | held (configs in #42) | N-42; N-hold |
| N-LT4 | Local test step 4: 20M learning check | planned | N-crate, N-hold |
| N-LT7-8 | Local test steps 7 and 8: tokenizer pilot, 20M hybrid against fallback against tokens (decides the architecture on real acceptance) | planned | N-crate, N-hold |
| N-3a | Stage 3a: block tokenizer (`ncm-blocktok-32`), frozen once it passes | planned | N-LT7-8 |
| N-LC | Long-context data (about 1B tokens at 64k) | planned, **unspecified** | N-hold |
| N-3b | Fine-tuning data re-keyed to the frozen harness prompts, with `lookup` traces | planned, **not in any plan** | H-hand; item 69 for `lookup` |

### Princeps-Lite 250M

| ID | Item | Status | Depends on |
| --- | --- | --- | --- |
| N-4 | Pretrain `tok-250m-base` and `ncm-250m-base` on the 20B-token mix (about 7 GPU days for both; replace with measured throughput) | planned | N-3a, N-hold, all data |
| N-5 | Long-context extension (YaRN to 1M) | planned | N-4, N-LC |
| N-6 | Base evaluation: bits per byte, benchmarks, speed, acceptance | planned | N-5 |
| N-7 | Fine-tune each base on the union of the Emperor and Consul sets | planned | N-6, N-3b |
| N-8 | Runtime hardening: constrained output, quantisation, 1M context, parity tests (`ncm-server` queue items) | held | N-hold |
| N-9 | Evaluate in Imperium under both harnesses against the R1 baseline (`imperium run --headless --json`) | planned | N-7, RH-4, P-6, R1 |
| N-10 | 1M-token context check | planned | N-7 |
| N-11 | Write-up and ablations | planned | N-9 |
| N-AL | Aligned variant: the base model plus the refusal data layer, fine-tuned separately | planned | N-7 |
| N-12 | Publish Princeps-Lite on Hugging Face (Apache-2.0; uncensored and aligned variants; model card; licence check) | planned | N-11, N-AL |
| P-3 | Princeps plan stage 3: Princeps in the catalogue and the app (replaces the Emperor and Consul house models) | blocked on published weights | N-12 |

### Princeps 1B

| ID | Item | Status | Depends on |
| --- | --- | --- | --- |
| N-1B-gate | Gate from the 250M result to the 1B run (architecture, token budget 60 to 150B) | **not in any plan** | N-9 |
| N-1B-data | Extra pretraining data (about 300 GB on D:) | planned | N-1B-gate |
| N-1B | Train the winning architecture from scratch (about 2 to 3 GPU weeks per 20B tokens, so roughly 6 to 22 weeks), fine-tune, evaluate | planned | N-1B-data, D-8bit, D-gpu |
| N-pub | `ncm-server` releases (`ncm-server-v<semver>`), later a wgpu backend | deferred | Princeps Q1, Q13, Q19, Q20 (NVRTC redistribution) |
| P-2b | Princeps plan stage 2b: release download and verification | deferred | N-pub |
| N-ship | Princeps 1B published and the default local model where it fits | planned | N-1B, P-2b, P-3 |

Exit for the track: Princeps-Lite meets the NCM acceptance table; Princeps 1B beats the R1 baseline
(Qwen3.5-4B) on the harness suites at 150+ tok/s on the RTX 5080 and installs from the app with
verified hashes.

## Order conflicts

Where the owner's order meets a hard dependency, and how this plan resolves each:

1. **Harnesses need app code.** H-run and every harness eval need RatioHost stages 2 to 7 and 13,
   the headless sandbox and resource-cap stages 2 and 3. Resolved: pulled into track 2, ahead of all
   other app work.
2. **Ratio's stage 24 needs app code.** The joint review needs RatioHost stages 1 to 13. Resolved:
   R-24 stays in track 1 but runs as RH-14 once RH-12 and RH-13 land; the rest of track 1 does not
   wait for it.
3. **The harness freeze does not wait for Ratio 1.0.** Ratio 1.0 follows the joint review, which
   needs RatioHost stages 1 to 13. H-freeze pins a released Ratio tag instead, so the harness track
   can close. Because Princeps starts only after tracks 1 to 4 (N-hold), Ratio 1.0 is out by then:
   the frozen hashes are re-cut against it before N-3b regenerates fine-tuning data.
4. **Princeps profile mechanics overlap RatioHost.** Princeps stage 4 and RatioHost stage 4 both
   define profile selection; D-prof decides which carries it.
5. **Ratio's slices need app wiring.** Slices E, C and X each need host support that no RatioHost
   stage carries yet; RH-LC is pulled into track 2 and needs a stage in the RatioHost plan.
6. **The relay and the phone app.** Relay R4 (cloud) needs the phone app shell (app), and phone
   features need R4; resolved by splitting the shell (PHONE, app track, no dependencies) from the
   features (after PT stage 3 and R4).
7. **Cloud runs beside earlier tracks.** It shares no code with Ratio or the harnesses, so it is not
   held behind them; the owner's decisions and the business items gate it.
8. **Princeps is last.** By owner decision, no Princeps work starts early, even work that needs no
   GPU (N-crate, N-42, N-1B-fit, N-LT5-6, N-3r, N-LC); all of track 5 waits for N-hold.

## Owner decisions

| ID | Decision | Blocks | Recommendation |
| --- | --- | --- | --- |
| N-hold | What lifts the NCM training hold | all of track 5 | **Decided 2026-12-01:** every item in tracks 1 to 4 finished, the cloud platform included |
| D-mode | Default mode for new interactive sessions, and for headless runs, schedules and environment agents | MODE | Chat for interactive sessions. Headless runs, schedules and environment agents default to chat (`native`) until the user enables Ratio (`ratio.enabled`, default false until RH-14), then to work; scored baselines such as R1 state their mode explicitly |
| D-prof | Which plan owns profile selection | RH-4, Princeps stage 4 | RatioHost stage 4, with `--profile` as an alias |
| Q9 | Whether code mode may call harnesses (Ratio stage 28) | R-28 | Option B, after code mode's security review |
| D-gpu | Weekly GPU hours for training (one RTX 5080 shared with evals) | N-4, N-1B | A fixed weekly block |
| D-8bit | 8-bit optimiser states for the 1B run | N-1B | Approve after the `train-memory` fit check |
| N-3r | Off-peak DeepSeek calls for 22 records | N-3r | Approve; small and off-peak |
| 59 | Windows signing service | 59, 1.0 | Choose before 1.0 work starts |
| O5, O15 | Cloud hosting provider and region; brand and domains | K0 staging, C7 | Pick now; staging waits on them |
| O1, O3, O4 | Provider sourcing and resale terms; the payments merchant-of-record question (O2 and the payments provider are decided) | K7, K8 | Start now; they take calendar time |
| O6, O8, O9, O11, O12, O13, O14, O16, O17 | Sign-in providers; default data policy; credit expiry; server-mode sign-in; auto top-up; default local caps; O14 and O16 per the cloud plan; relay price | K2, K7, terms, nothing (O11: refuse first, shipped in #327), K3, C5, R8 | As the cloud plan recommends |
| R-O1, R-O2 | Where the relay source lives; relay terms | R0, R8 | As the relay plan recommends |
| CI-bill | Fix Actions billing or add a self-hosted runner for Imperium-Cloud | Cloud CI before K2 | A self-hosted runner if billing stays blocked |

## Gaps

Plans that do not exist yet and are needed by the items above: the Princeps training crate and
schedule (N-crate, N-1B-gate), long-context data (N-LC), harness-keyed fine-tuning data (N-3b),
item 64, item 69, item 59, task-scoped context, a RatioHost stage for RH-LC, the native phone app
shell (needed by relay R4), the
media sidecar and video, Ratio stage L's scope, the Apparitor eval set, and the cloud portal
frontend and support runbook.

## Risks

- **One GPU for everything.** Evals and training share the RTX 5080 under the one-model-at-a-time
  rule, so the 1B run is the long pole.
- **Ratio API churn.** Each `HOST_API_VERSION` bump breaks the host and may re-cut frozen prompt
  hashes; R-1.0 ends this after the joint review.
- **The H2 gate failure.** If Consul cannot reach the gate, H-freeze slips, and with it every later
  track.
- **Princeps waits on the business items.** Track 5 starts only after the cloud launch gate (K8),
  which needs the business and legal items; their calendar time now delays Princeps too.
- **Branch drift.** A0 closes the `main` gap; one release per milestone keeps it closed.
- **Princeps may not beat the stand-in.** The NCM plan's fallback designs apply, and Imperium keeps
  llama.cpp models as the default until one does.
