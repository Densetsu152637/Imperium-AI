# Plan: Imperium ecosystem roadmap

Revision: 2026-12-01, revision 1. Covers all six repositories: Imperium-AI (the app), Ratio (the
harness language) and Imperium-AI's RatioHost, Imperium-Cloud, and Princeps (Imperium-Models and
Imperium-Research), with Imperium-Nursery riding the app's releases. It sequences the existing
per-track plans ([roadmap](../12-roadmap.md), [RatioHost](ratio-host.md),
[Princeps](princeps-local-model.md), [Imperium Cloud](imperium-cloud.md), Ratio's
`docs/plans/ratio-roadmap.md`, Imperium-Research `docs/roadmap.md` and
`docs/next-concept-modelling/plan.md`); where they disagree on a stage's content, the track's own
plan wins and this file is corrected.

## Summary

Six phases take the ecosystem from today's experimental build to a shipped Princeps 1B, and
Princeps training is the last thing that starts. Training waits for two things only the earlier
phases can produce: frozen harness prompts to key the fine-tuning data, and an eval baseline
Princeps must beat.

| Phase | Theme | Main output | Indicative window |
| --- | --- | --- | --- |
| 0 | Consolidate | Open PRs landed, experimental promoted to main, Ratio v0.5.2 pinned everywhere | Early Dec 2026 |
| 1 | Ratio drives the agent loop | RatioHost stages 2 to 5, Emperor and workers running for real, Cloud private alpha (K1) | Dec 2026 to Jan 2027 |
| 2 | Full harness surface and safety | RatioHost stages 6 to 13, std packages, parity suite, resource caps, Consul escalation | Jan to Feb 2027 |
| 3 | Harden and ship 1.0 | Joint security review (stage 24), signed installers, Ratio 1.0 API freeze, Cloud portal and payments in test mode | Feb to Mar 2027 |
| 4 | Baseline and freeze | R1 broad eval, harness evals on a stand-in model, harness prompts frozen and handed off, default switch to `std:default`, Cloud launch gate | Mar to Apr 2027 |
| 5 | Train Princeps | Princeps-Lite 250M trained, evaluated and published, then Princeps 1B trained and shipped as the default local model | Apr 2027 onward (GPU-bound) |

The windows are estimates from the current pace of merged work. Phase 5 is bound by GPU time on
one RTX 5080, not by engineering.

## Where things stand (1 Dec 2026)

| Track | Repo | Done | In flight | Not started |
| --- | --- | --- | --- | --- |
| Imperium app | Imperium-AI | Roadmap phases 0 to 11 merged; items 1 to 53 and 56, 57, 60 mostly implemented; harnesses moved in (#367) | 1.0 release; server package (stage 1 of 11); harness pin to Ratio v0.5.2 (#386); worker return contract (#383); git driver hardening (#373); README refresh (#156) | Items 47, 54, 55, 59, 61, 62, 64 to 66, 68 to 70; task-scoped context |
| Ratio and the host | Ratio, Imperium-AI | Ratio stages 1 to 12, C, 23 (Ratio part); slices P0 to P2b, D4, F, Q2, T, R; v0.5.2. RatioHost stages 1, 1b, 1c | Slice D constrained decoding (Ratio #42) | Slices E, C, X, S; stage L linter; RatioHost stages 2 to 16; joint stage 24 review |
| Imperium Cloud | Imperium-Cloud, Imperium-AI | Client C1, C2, C3; cloud K0 CI, K1.0 scaffold, K1.A ledger | C4 catalogue (#385); K1.B accounts (Cloud #14); K1.C gateway (Cloud #12); cloud plan (Cloud #3) | Staging deploy (needs a host); K2 to K9; C5 to C7; all business and legal items |
| Princeps | Imperium-Models, Imperium-Research | NCM stage 1 speed gate; stages 2 and 3 data (20B-token mix, SFT sets); `ncm-server` runtime and Imperium's `ncm:` backend (#335); harness designs (R5) | Speed backlog and 1B configs (Models #42); refusal layer (Models #43) | Local test steps 5 to 8, block tokenizer (3a), pretraining, fine-tuning, publication |

Two things need attention now: `main` in Imperium-AI is about 390 commits behind `experimental`,
and its README still says no application code exists.

## The phases

Each phase lists its work per track and ends on exit criteria that must be demonstrated, not
assumed.

### Phase 0: Consolidate (early Dec 2026)

- **App:** merge #386 (Ratio v0.5.2 pin), #383, #373 and #156; promote `experimental` to `main`
  as 0.3.0; triage the dependabot PRs.
- **Ratio:** merge Slice D (Ratio #42, `HOST_API_VERSION` 4) and release it, so the host builds
  against it from the start.
- **Cloud:** merge K1.B, K1.C and the cloud plan; merge C4 (#385).
- **Princeps:** land Models #42 and #43; no GPU training.

Exit: `main` equals the latest release in Imperium-AI; one Ratio pin (`harnesses/RATIO_REV`) is
used by both the harnesses and RatioHost; every open PR is merged, closed or rebased with a reason.

### Phase 1: Ratio drives the agent loop (Dec 2026 to Jan 2027)

- **Ratio:** slices E (examples) and C (context budgets), which small models need most; the O3
  request (an API listing a package's prompt constants).
- **App (RatioHost):** stage 2 (conversations, chat, the shared framing, the eval re-baseline),
  stage 3 (dispatch on any conversation), stage 4 (harness profiles and the switch, item 58),
  stage 5 (complete headless evaluation).
- **App (other):** resource caps (item 68) and the headless sandbox, which unblock unattended
  harness runs and R1.
- **Cloud:** finish K1 as a private alpha with the owner's own provider key; choose a host (O5)
  so staging can deploy.
- **Princeps:** Princeps plan stages 2a (user-built `ncm-server`) and 4 (harness profiles); 1B
  configs and the memory-fit check (no training).

Exit: `imperium run --headless --harness emperor` completes delegation tasks on Qwen3.5-4B with
Aedile, Apparitor and Quaestor as workers; tape record and replay work through the CLI; the Ratio
contract suite passes against RatioHost in CI; Cloud K1's acceptance suite passes against the real
service.

### Phase 2: Full harness surface and safety (Jan to Feb 2027)

- **App (RatioHost):** stages 6 (agents and workers), 7 (memory and session), 8 (context and
  tools), 9 (floor and plugin gates), 10 (authored harnesses), 12 (security clients and the live
  view), 13 (parity suite and built-in packages).
- **App (other):** Consul escalation workflow (item 64) on `std:consul_escalation`; reactive tool
  loading (item 61) measured and switched to `auto` if it holds.
- **Ratio:** finish the Ratio part of stage 21; slices X and S; respond to host findings.
- **Cloud:** K2 (portal, device sign-in, passkeys) against client C3; C5 (usage, balance, local
  caps).

Exit: the parity suite is green on every PR; `std:consul_escalation` is selectable; a write to a
harness folder asks every time in every mode; an unapproved plugin's harnesses do not load.

### Phase 3: Harden and ship 1.0 (Feb to Mar 2027)

- **Both:** stage 24, the independent review across Ratio and Imperium, with fixes, fuzzing and
  limit tests; decide whether `ratio.enabled` defaults to true.
- **Ratio:** stage L linter; declare a 1.0 API (`HOST_API_VERSION`, `TAPE_VERSION` and
  `IR_VERSION` frozen until 2.0).
- **App:** Windows signing and per-machine install (item 59); interface polish (item 47); the
  harness picker and remaining clients (RatioHost stage 15); the vision's 1.0 success criteria.
- **Cloud:** K3 payments in test mode, K4 abuse controls, K5 admin console, C6 disclosure;
  business and legal prerequisites settled (O1 provider resale terms first).

Exit: signed installers on three platforms pass the smoke test; the review has no open
acceptance-changing finding; Imperium 1.0 and Ratio 1.0 are tagged.

### Phase 4: Baseline and freeze (Mar to Apr 2027)

- **Research:** R1 broad out-of-the-box eval (100+ areas, three arms) inside the headless
  sandbox; R3 small-model sweep; R5 stage 3 harness evals on Qwen3.5-4B.
- **Harnesses:** freeze the Emperor, Consul and worker system prompts, tool sets and sampling
  settings; hand them to the NCM session (R5 stage 4).
- **App:** after one release of opt-in use, default harness `std:default` (stage 26); reference
  MCP server (item 69) so `lookup` traces can enter the training data.
- **Cloud:** K6 observability, K7 more providers and ZDR, C7 staging smoke test, K8 launch gate;
  paid launch only when the business items are done.

Exit: baseline scores for every suite are recorded with build, prompt hashes and settings; harness
prompts are tagged as frozen; the NCM session confirms receipt. This lifts the training pause.

### Phase 5: Train Princeps (Apr 2027 onward)

1. **Gates before pretraining:** local test steps 5 to 8; stage 3a block tokenizer, frozen once
   it passes; fine-tuning data regenerated against the frozen harness prompts, with `lookup`
   traces.
2. **Princeps-Lite (250M):** pretrain `tok-250m-base` and `ncm-250m-base` on the 20B mix (about 7
   GPU days for both); long-context extension; base eval; fine-tune; evaluate inside Imperium
   under the Emperor and Consul profiles against the Phase 4 baseline; long-context check;
   write-up; publish `princeps-lite-ncm-250m` and its aligned variant.
3. **Princeps (1B):** fetch the extra data (about 300 GB); train the winning architecture on 60
   to 150B tokens (about 2 to 3 GPU weeks per 20B, so roughly 6 to 22 weeks); fine-tune;
   evaluate; publish.
4. **App:** Princeps plan stages 2b, 3, 5 and 6; the first-run card gets a real download; Princeps
   becomes the default local model where it fits.

Exit: Princeps-Lite meets the NCM acceptance table; Princeps 1B beats the Phase 4 Qwen3.5-4B
baseline on the harness suites at 150+ tok/s on the RTX 5080, and installs from the app with
verified hashes.

## How the tracks depend on each other

1. **Ratio to the host.** Each Ratio slice the harnesses need (D, E, C) is released before the
   RatioHost stage that uses it, and Ratio's API freezes at 1.0 in Phase 3.
2. **App safety to evals.** Resource caps and the headless sandbox (Phase 1) let R1 and the
   harness evals run unattended in Phase 4.
3. **Host to harnesses.** Emperor and the workers cannot run their loops until RatioHost stages 2
   to 5 land; Consul escalation needs stage 13's `std:consul_escalation`.
4. **Harnesses to Princeps.** Fine-tuning data is keyed by the harness system prompts, so they
   freeze before any data is regenerated or any GPU training starts.
5. **Client to cloud.** Each cloud stage is checked against its client stage (C3 before K2, C5
   before K3), and the paid launch also waits on the business items.

## Decisions and risks

| Decision | Needed by | Recommendation |
| --- | --- | --- |
| Cloud hosting provider and region (O5) | Phase 1 | Pick one now: staging and the K0 exit wait on it |
| Provider resale terms, legal entity, merchant setup (O1 to O4) | Phase 3 | Start now; they take calendar time and gate the paid launch, not the alpha |
| What lifts the NCM training pause | Phase 4 | The frozen-harness hand-off at the end of Phase 4 |
| Weekly GPU hours for training | Phase 5 | A fixed weekly block; evals and training share one RTX 5080 |
| 8-bit optimizer states for the 1B run | Phase 5 | Approve after the memory-fit check shows the accuracy cost |

Risks:

- **One GPU for everything.** Evals and training share the RTX 5080 under the
  one-model-at-a-time rule, so the 1B run is the long pole.
- **Ratio API churn.** Every `HOST_API_VERSION` bump breaks the host; the Ratio 1.0 freeze in
  Phase 3 ends this before training data is generated.
- **Private-repo CI.** GitHub Actions billing blocks hosted runs on Imperium-Cloud; fix billing or
  add a self-hosted runner before K2.
- **Branch drift.** `main` trails `experimental` by about 390 commits; Phase 0 closes that and a
  release per phase keeps it closed.
- **Princeps may not beat the stand-in.** The NCM plan's fallback designs apply, and Imperium keeps
  llama.cpp models as the default until one does.
