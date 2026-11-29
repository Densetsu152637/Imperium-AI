# Plan: RatioHost, Ratio harnesses driving Imperium's agent loop

Revision: 2026-11-30, revision 4 (the pin is Ratio v0.5.1 or later through
`harnesses/RATIO_REV`, after v0.5.0's `context` rendering fix; Imperium never renders a `Prompt`
itself; revision 3 made the pin shared, moved `meta.setting` into stages 1 and 4 and recorded
that O3's prompt constants need a Ratio API; revision 2 folded in the plan-gate critique of
PR #371, F1 to F8, the O2 gap and three improvements, and the user's decisions on O5, O8 and O11),
written against `experimental` at `16265aff` (last updated). Revision 1 was `96ae76de`,
revision 2 `5a76d54a`, revision 3 `eda51408`.
Status: stage 1 in progress (#379). Roadmap [item 58](../12-roadmap.md#next-in-order) (the
harness switch), with [item 64](../12-roadmap.md#next-in-order) (Consul escalation) and
[item 67](../12-roadmap.md#next-in-order) (Princeps and harness profiles). In Ratio's own
numbering this is "stage 13" onwards: the Imperium side of Ratio specification chapter 10's
stages 13 to 28, which the Harnesses session's `harnesses/README.md` calls "RatioHost (stage 13)".

Ratio is the language the Emperor, Consul and worker harnesses are written in. It is built in its
own repository ([Ratio](https://github.com/Densetsu152637/Ratio)) and released by tag. Imperium is
a host: it implements Ratio's `Host` trait over its own engine, so a Ratio package can be the
agent loop of a root agent or a subagent while Imperium keeps every authority decision. This plan
says where that host lives, how each trait method maps onto the engine, how state is persisted and
resumed, how packages are loaded and trusted, what the CLI and RPC surface is, and the stages that
build it, starting with the smallest slice that runs end to end: Consul, headless, against a
scripted model.

Ownership:

| Who | Owns |
| --- | --- |
| Imperium Implementation (this plan) | `RatioHost`, the engine seams it needs, the harness registry and its trust, pinning and switching, the `[harness]` and `[ratio]` settings, the protocol, the CLI flags, the clients, the parity suite |
| Ratio session (Ratio repository) | The language, the `Host` trait and every type crossing it, the tape, the session store, `std/`, the framing vectors, the host contract suite |
| Imperium Harnesses session (`harnesses/`, PR #367) | The content of the Emperor, Consul, Aedile, Apparitor and Quaestor packages, `harnesses/driver`, `harnesses/RATIO_REV` |

Ratio specification chapter 10 lists the engine seams as "owned by the research session"; that
ownership moved (user decision): the Imperium Implementation session owns all Imperium
implementation, app and engine seams included, and tells the research session when a harness
surface ships.

## Settled inputs

These were decided before this plan and are not reopened here.

- **The pin** (revised 2026-11-29 at the Harnesses session's request). One shared pin: the tag
  in `harnesses/RATIO_REV`, which must be a Ratio release tag, and the same tag in
  `ratio-lang = { git = "https://github.com/Densetsu152637/Ratio", tag = "<RATIO_REV>" }`. It is
  to be **v0.5.1 (or later) once released**. The user asked for the harnesses in Ratio's
  functional syntax with `meta.setting`, which v0.4.0 (`73104e6`, draft 0.26) has neither of.
  v0.5.0 is tagged (`508f8c0`, draft 0.30, `meta.setting`, functional syntax), but a v0.5.1
  security patch is coming: an included untrusted `context` was rendered as real prior turns, a
  rule-6 prompt-injection route, so the pin waits for v0.5.1. v0.5.1 changes `prompt_hash` and
  the tape's request digests for programs that include a prompt with a `context`, so hashes and
  tapes recorded under v0.5.0 do not carry over for those programs. At draft 0.29 (`449f70e`)
  the versions were unchanged from v0.4.0 (`HOST_API_VERSION` 3, `TAPE_VERSION` 3, `IR_VERSION`
  2); if v0.5.1 changes any of them, stage 1 adapts to that release.
- **What host trait version 3 requires of Imperium:**
  - `Host::wall_clock()` overridden (the default reports UTC as local time).
  - `Suspend::Control` (answered by Ratio's scheduler; a host that runs evaluations through
    `Evaluation` only has to not treat it as an error).
  - `Finished::notices` surfaced to the session.
  - One `ratio::SessionStore` per agent for the life of the session, given to every turn with
    `Evaluation::with_store`. Every record `take_journal()` returns is journalled after every turn,
    the sealed `evict` records included, and none is dropped; `restore` is called on resume,
    oldest first.
  - `ModelRequest` carries `rendered: Arc<Rendered>` (parts already framed by Ratio, sent as they
    are), plus `schema`, `attempt`, `temperature`, `logprobs` and `raw`.
  - `ModelResponse` carries `tokens` and `finish`.
  - `Countable::Rendered`.
  - `Host::stream` returns a `ModelStream`; at most 65,536 deltas and 16 MiB of text
    (`MAX_STREAM_DELTAS`, `MAX_STREAM_BYTES`); a cancelled stream reports the usage actually
    spent.
  - `FrameCtx::main_system: Option<MainSystem>` (`Replace(Arc<str>)` or `Append(Arc<str>)`) is
    applied to the main conversation before the turn's first model call, and its
    `{ kind, digest }` goes on the tape.
  - Any text Imperium frames itself matches Ratio's `conformance/framing/vectors.jsonl`.
  - Packages load with `StdRegistry::embedded()` as the built-in registry, plus the authored
    harness API (`ratio::authored`, `offerable`, `decode_arguments`, closures, `closure_hash`,
    `is_authored`).
- **Ratio's critic's integration test:** a trusted `meta.harness` caller that loads an authored
  harness sees rewritten errors and untrusted results.
- **`meta.setting`, in the pin** (draft 0.27, present in v0.5.0): an engine operation
  (`Host::operate`, `OpFamily::Meta`, builtin `"meta.setting"`, arguments `key` and `package`)
  that returns trusted text of at most 4 KiB, or none, read from `[harness.settings."<package>"]`
  in the user's and the environment's configuration only, and never for an authored package.
  Revision 1 planned it as a later stage; with the shared pin, stage 1 answers it (Imperium reads
  the user's configuration only, [D15](#d15-ratio-and-harness-keys-in-an-environments-config)).
- **Open joint item:** the session store's seal has no epoch, so whoever can edit the journal can
  roll the store back (not strip labels). The Imperium side is proposed in [D6](#d6-the-store-journal-and-rollback).
- **The spike.** Branch `spike/ratiohost-11a` (draft PR #343, closed, never merged, head
  `365d942a`), crate `crates/imperium-ratio-host`: a `Host` against Ratio `a0f7719` with frame
  records, the permission gate, an approvals adapter with atomic withdrawal, chat clients, the
  memory embedder, token counting, secret paths, and a recorded and replayed turn through
  `TapeHost`. It is the starting point; its parts are moved, not rewritten.
- **What the Harnesses session needs:** harness profiles that load packages from `harnesses/`;
  `--harness <profile>` on `imperium run --headless`; a method set passed through harness
  arguments from a profile (request b); `--print-prompt --harness` (request c); `model.window`
  for `ncm-server` (request d).
- **Imperium's security model applies unchanged:** harness output is untrusted; the permission
  floor, `user_only` checks and isolation tiers stay authoritative; Ratio's labels (`Secret` and
  the rest) are honoured; a harness cannot widen its agent's permissions; headless commands run
  only in a throwaway sandbox ([headless runs](permissions-claude-parity.md#headless-runs)).

## Goals

Each goal is boolean, with the check that decides it. "CI" is this repository's CI on the pull
request; every headless check runs against a scripted OpenAI-compatible endpoint in a temporary
workspace inside the test, never against the user's files.

1. `imperium run --headless --json --harness consul --task <h2 fixture>` runs Consul's `@turn`
   entry through the agent loop against a scripted endpoint and prints a reply whose `harness`
   field names the package, version and IR hash. Check: CI test in `imperium-cli` (stage 1).
2. A turn recorded with `--ratio-tape` replays with no call to the endpoint and the same reply.
   Check: CI test (stage 1).
3. Ratio's host contract suite (`ratio::host_tests`, feature `host-tests`) passes against
   `RatioHost`, and the framing vectors pass against Imperium's own framing helpers. Check: CI
   (`host_tests::frames` from stage 1, `run_all` from stage 3; the vectors of the helpers each
   stage builds).
4. No Ratio program reaches a tool, model or setting the native loop's agent could not reach in
   the same session: every call passes the frame's `CallScope`, the safety floor, deny rules,
   `user_only` checks, the mode and the isolation tier. Check: the twin tests of stage 3 (one per
   permission path, each the twin of a native-loop test).
5. A labelled value never reaches a hosted model, a network tool or a client unredacted. Check:
   the unguarded sink cases of the contract suite and the redaction tests of stage 4.
6. A session that resumes restores every agent's session store from the journal, and a journal
   rolled back to an earlier valid state restores nothing for that agent. Check: CI tests (stage 1
   for the store, [D6](#d6-the-store-journal-and-rollback)).
7. Emperor runs headless with Consul gating its plan, and the worker packages run as subagents.
   Check: CI tests (stages 3 and 6).

## Scope and non-goals

In scope: the host adapter, the engine seams, persistence and resume, streaming and cancellation,
the main system prompt, package loading and trust, harness profiles, the CLI and RPC surface, the
Harnesses requests (b) to (d), the security bindings, and the client stages.

Not in scope: the language and its changes (a Ratio pull request first, then a release, then a
bump here); the content of the harness packages; training Princeps; publishing `ratio-lang` to
crates.io; code mode calling harnesses (Ratio Q9, the user's decision, recorded as an optional
last stage only).

## Assumptions

- Ratio stays pre-1.0: a minor release may break the API, `HOST_API_VERSION` changes with every
  trait change, and each bump here is its own pull request (Ratio chapter 10, "How Imperium pins
  Ratio").
- The Harnesses session's PR #367 merges before stage 1 does (stage 1 loads `harnesses/consul`).
- Princeps plan [stage 4](princeps-local-model.md#stage-4-harness-profiles) builds the profile
  mechanism (agent-file fields, built-in source, reserved names, the root opt-in); this plan adds
  the `ratio:` harness resolution on top. If that stage has not landed when this plan's stage 4
  starts, stage 4 carries its mechanism exactly as that plan specifies it.
- `ratio.enabled` stays `false` by default until the security review (stage 14). Every stage is
  behind it.

## Relevant paths

`crates/imperium-engine/src/{agent/turn.rs,agent/tools.rs,agent/prompts.rs,agent/delegation.rs,agent.rs,model.rs,budget_gate.rs,journal.rs,compact.rs}`,
a new `crates/imperium-engine/src/ratio/`, `crates/imperium-api/src/framing.rs`,
`crates/imperium-models/src/` (chat requests), `crates/imperium-policy/src/` (dispatch decision
and floor), `crates/imperium-core/src/{state.rs,eval.rs,config.rs}` and a new
`crates/imperium-core/src/harnesses/`, `crates/imperium-cli/src/eval.rs`,
`crates/imperium-protocol/` (events, methods, tool schemas), `crates/imperium-config/`,
`harnesses/` (Harnesses session), `deny.toml`, `Cargo.toml`, `.github/workflows/ci.yml`,
`scripts/ci/`. Spike: `crates/imperium-ratio-host/` on `spike/ratiohost-11a`.

## Related docs

Which wins on conflict:

- Ratio specification at the pinned tag (`spec/`, chapters 03, 04, 07, 08 and 10) wins on the
  language, the trait and the tape.
- This plan wins on the Imperium side of the integration where it differs from chapter 08's
  description (each difference is recorded under [decisions](#decisions) and reported to the Ratio
  session).
- [Permissions plan](permissions-claude-parity.md) and
  [05](../05-tools-and-isolation.md#permissions) win on every permission rule; nothing here
  relaxes them.
- [Princeps plan](princeps-local-model.md) wins on profiles' file format, the model ids and the
  `ncm:` backend; this plan wins on what a `ratio:` harness does.
- [03](../03-agent-engine.md) wins on the native loop's behaviour, which the parity suite pins.
- [12](../12-roadmap.md) items 58, 64 and 67 win on scope.

## Current state

Found on `experimental` at `16265aff`:

- No Ratio code: no `ratio-lang` dependency; `deny.toml` has `allow-git = []` and
  `unknown-git = "deny"`.
- The agent loop is one native loop (`Agent::run_turn_with` in `imperium-engine`
  `agent/turn.rs`), one conversation per agent, with `Agent` and its turn functions
  `pub(crate)`. Tools run through `agent/tools.rs` with the permission decision of
  `imperium-policy`. `BudgetGate` (`budget_gate.rs`) is asked before every model call.
- The session journal is append-only JSON Lines of `AgentEvent` (`journal.rs`), with no integrity
  protection; agent state lives in `<id>.agents/` beside it ([agent state](../03-agent-engine.md#agent-state)).
- No per-session secret key exists.
- `imperium-api::framing` has four tag-defusing helpers, each pinned byte for byte by its own
  tests; none is tested against Ratio's vectors, and they do not implement Ratio's rules (the
  safe-set opener reading, the bracket names, `data` and `task` blocks).
- `imperium run` (`imperium-cli` `eval.rs`, JSON schema version 1) has `--agent`, `--variant`,
  `--flag`, `--print-prompt` and `--subagent-replay`; its `--flag harness=…` is the harness
  aids switch, not a harness choice.
- `harnesses/` is not on `experimental` yet: PR #367 moves it here. `harnesses/RATIO_REV` now
  pins Ratio `449f70e` (draft 0.29); v0.5.0 is now tagged and v0.5.1 is the release the shared
  pin waits for. Consul runs on Ratio's
  `ScriptedHost` through `harnesses/driver`; Emperor's and the workers' loops wait for this plan.
- The spike's `RatioHost` was accepted against Ratio `a0f7719` (`HOST_API_VERSION` 1 at the time);
  it renders text prompts only, answers no conversation operation, and keeps no session store.

## Decisions

### D1. Where the host lives

**Decision: a module tree in `imperium-engine`, `crates/imperium-engine/src/ratio/`**, with the
spike's engine-free parts as submodules that depend only on `ratio` and `imperium-api`:

| Module | From the spike | Contents |
| --- | --- | --- |
| `ratio/mod.rs` | `lib.rs` | `RatioHost` (the `impl Host`), `HostConfig`, the `HOST_API_VERSION` assertion |
| `ratio/frames.rs` | `frames.rs` | Imperium's own record of frames, `open_frame` and `close_frame` checks |
| `ratio/gate.rs` | `tools.rs` | The class table, secret-path matching, the mapping to `imperium-policy`'s decision |
| `ratio/approvals.rs` | `approvals.rs` | The adapter over the session's approval broker, atomic withdrawal |
| `ratio/models.rs` | `models.rs`, `generate` | `Rendered` to chat messages, `generate`, `stream`, `count_tokens`, cards |
| `ratio/store.rs` | (new) | The per-agent `SessionStore`, the journal envelope and restore ([D6](#d6-the-store-journal-and-rollback)) |
| `ratio/tape.rs` | `tape.rs` | Tape files, record and replay |
| `ratio/driver.rs` | (new) | The `TurnDriver` that runs an entry for a turn |
| `ratio/ops.rs` | `operate` | The engine operations (`context.*`, `eval.*`, `session.*`, `model.window`, `meta.setting`) |

The daemon side (registry, sources, pinning, settings, protocol) lives in a new
`crates/imperium-core/src/harnesses/`, and the CLI flags in `imperium-cli`.

Why: the host needs the engine's conversations, dispatch, compaction, prompts and agent records,
which are `pub(crate)` today. Inside the engine it reaches them through crate-private seams; a
separate crate would make them public API of the engine and add a crate cycle (the engine's turn
loop calls the driver, the driver calls the engine). Ratio chapter 10 places `RatioHost` in the
engine for the same reason.

Rejected:

- **A separate crate** `imperium-ratio-host` (the spike's shape). It kept the git dependency out of
  the engine, but it needs `Agent`, the turn functions and dispatch made public, and a trait seam
  for the driver in both directions.
- **A cargo feature on the engine.** Two builds to test on three operating systems for a gate that
  `ratio.enabled` already provides at run time. Revisit if `ratio-lang` adds more than 20 % to a
  clean `imperium-core` release build (measured in stage 1).
- **A separate process** (Ratio chapter 01 rejected it: every effect would cross a process boundary
  and the authority would be split).

**Dependency hygiene.** `deny.toml` allows exactly `https://github.com/Densetsu152637/Ratio` as a
git source. A new CI script, `scripts/ci/check-ratio-pin.sh` (like `check-monty-pin.sh`), fails
unless `ratio-lang` resolves from a `tag` of that repository with a GitHub release for the tag,
no `[patch]` entry names it, `Cargo.lock` holds the tag's commit, and Cargo's `ratio-lang` tag
equals the tag in `harnesses/RATIO_REV` (one pin for the host and the packages:
[D11](#d11-one-ratio-pin)). A draft pull request may use `rev = "…"` equal to `RATIO_REV`'s
commit while the tag is not cut (Ratio's pre-release rule); a ready one may not.

### D2. How the host maps onto the agent loop

A `TurnDriver` seam in `agent/turn.rs` chooses between the native loop and a Ratio entry for each
turn, from the agent's pinned harness. Everything before the driver stays the engine's and runs
for both (input guard, attachments, slash commands, `prompt.submit` hooks, compaction on a model
switch, checkpoints, the harness aids' de-reference call charged to the turn's budget,
`turn_started`); everything after runs for both (`turn_completed`, the conversation save,
`turns.jsonl`, the entry obligations). The Ratio driver:

1. builds the session frame's scope from the agent's effective authority at that moment: its tool
   set after profile narrowing, its permission mode, the session's deny and ask rules, its paths
   and grants, its model location, its remaining budgets, its depth and width limits, and whether
   anyone attends;
2. pins what the prepared program loads (`Prepared::loaded()`: packages by IR hash, harnesses,
   `with` block sites) and starts the entry, as the spike does;
3. runs `ratio::evaluate_with` with the session's `RatioHost` wrapped by `TapeHost` (record, or
   replay for `--ratio-tape` replay), `with_store(agent's store)` and `with_tape`;
4. after `Finished`: journals the store's records and the tape, surfaces `notices`, maps the
   `Reply` (text and status) onto the turn's outcome. A raised error ends the turn as failed with
   the error's kind and message, redacted.

| `Host` method | Imperium seam |
| --- | --- |
| `generate`, `stream` | The agent's chat clients (`imperium-models`) for the routed model, `BudgetGate` before the call, usage after, the model's request timeout from the deadline |
| `count_tokens` | The model server's tokenizer where it has one, else the estimate; never a hosted tokenizer for labelled text |
| `resolve_model` | The model table and routing (`model.rs`): catalogue ids, the `princeps` alias of the Princeps plan, headless `--model-alias`; `local` cards priced at 0; a hosted card has a price only when one is configured |
| `embed` | The memory embedder (`memory.embedding_model`) |
| `call_tool` | The agent's dispatch: `CallScope` first, then the secrecy flag, then `imperium-policy`'s decision and the safety floor, hooks, approvals, events; providers matched as the agent loop matches them |
| `tool_class` | Imperium's class table (unlisted tools `drain`, no command `abort` until the read-only classifier, MCP read-only only from the user's configuration) |
| `is_secret_path`, `source_labels` | `ratio.secret_paths`, secret commands and private memory |
| `conversation`, `conversation_digest`, `conversation_labels`, `chat` | Engine-owned conversations with handles, a chained digest per message and labels (stage 2) |
| `open_frame`, `close_frame` | `ratio/frames.rs`, checked against Imperium's own record of the parent |
| `operate` | `ratio/ops.rs`, by family; an unknown built-in is `Unsupported` |
| `approve` | The session's approval broker; refused unattended |
| `now`, `wall_clock`, `seed`, `timer` | `Instant::now`, the system clock with the local zone's offset (chrono), 32 bytes from the OS generator per turn, a timer spawned on Imperium's runtime |
| `emit` | Session events, redacted |

**Routing.** A frame's `model` setting is a preference resolved through routing and the session's
location confinement, exactly as a named agent's model is; an unavailable model or one outside the
allowed location raises `NotFound` or `Denied { by: attenuation }` in the program, never a silent
fallback to a hosted model. **Budgets.** Ratio's frame ledgers admit by reservation; Imperium's
`BudgetGate` still decides every call (session, environment and global budgets, `--token-ceiling`
and `--cost-ceiling`), and under any cost cap it refuses a hosted model without an explicitly
configured price (a price of 0 counts as priced; `local` cards are 0). The usage of every call is
charged to both. **Executors.** Every host future spawns its work on Imperium's tokio runtime and
returns a future that only awaits it, because Ratio polls host futures from its own scheduler
(the spike's `Task` and timer pattern).

### D3. Models, rendering and streaming

- **Rendered requests are sent as they are.** `Rendered.system` becomes the system message (parts
  joined with blank lines) and each `Message` one chat message with the same role and text. On
  `generate` and `stream` Imperium adds nothing: no system prompt of its own, no tools, no
  framing. The program's untrusted parts arrive already framed by Ratio. On `chat` (an
  engine-owned conversation) the engine's assembled prompt and the conversation are sent, as the
  native loop sends them.
- **Imperium never renders a `Prompt` value itself** (an obligation from Ratio for this stage
  line). `context.append_user` and the `instructions` of `model.chat` and `model.chat_as` pass a
  `Prompt` to the host opaquely, and Ratio has no public render entry point yet. RatioHost uses
  Ratio's forthcoming public render function, which the Ratio session is to confirm; until a
  release has it, those built-ins (and any other that hands the host an unrendered `Prompt`)
  answer `Unsupported` with a message naming the built-in, before any model call or conversation
  change. Reimplementing Ratio's renderer here is rejected: if it ever had to be done, it would
  have to apply rule 6 and the `included` mark (an included untrusted `context` is data, never
  real prior turns, the v0.5.1 fix), and the test of stage 2 below would bind it either way.
- **The other request fields.** `max_tokens` is sent as given (the admission's effective value).
  `schema` uses the strongest mechanism the route has (`response_format` JSON Schema, llama.cpp
  `json_schema`, vLLM guided JSON) and none where it has none (Ratio validates and repairs the
  reply itself; an `ncm:` row has none, Princeps plan D2). `temperature` applies when neither the
  frame nor the options set one. `logprobs` is requested where the endpoint supports it, else
  `tokens: None`. `raw` uses the completions route where the endpoint has one, else
  `Unsupported`. `attempt` goes into the request's journal record only.
- **Responses.** `finish` from the provider's finish reason (`length` is `MaxTokens`); `tokens` from
  the provider's logprobs; usage from the provider, else the count of the prompt from admission
  plus the tokenizer's (or the estimate's) count of the text.
- **Streaming.** `Host::stream` runs the chat client's stream on Imperium's runtime and feeds a
  bounded channel the `ModelStream` reads. The host counts deltas and bytes: past 65,536 deltas or
  16 MiB it ends the request and yields `Failed(ModelFailed, usage)`. When the cancellation token
  fires it drops the request (the HTTP stream closes; a local server frees its slot as Princeps
  plan stage 1 tests) and yields `End { finish: Cancelled, usage }`, where `usage` is an
  estimate: Imperium's count of the input (four characters a token where the server has no
  tokenizer) plus its count of the text received, since a cancelled stream reports nothing. The
  same usage is charged to the session's budgets, and a request whose future is dropped before
  it ends is charged its estimate too. Every delta carries the request's labels. `generate` uses
  the same streaming path and collects it, so a cancelled `generate` reports the same usage.
- **What clients see.** A `model.chat` on the main conversation streams to the transcript as the
  native loop's call does. Other calls are not streamed as text: they appear in the
  `harness_call_*` events with their usage, and their text stays in the journal (redacted when it
  leaves the daemon).
- **`model.window` (request d).** Answered in `operate` (the built-in reaches the host as an
  engine operation): the window Imperium knows for the resolved model, by the rule of
  `effective_window` in `agent/turn.rs`: the server's reported context when the model is loaded,
  else the model table's, else a local model's planned window. For an `ncm:` model that is
  `runtime.ncm.context` (32,768 by default) capped by the model's ceiling, and `/props`'s value
  once the server runs (Princeps plan D2 and D4). `none` when unknown. The answer is an effect
  result, so it is on the tape and replays.

### D4. The main system prompt

When the entry's frame has `main_system`, the driver applies it to the main conversation before the
turn's first model call on it, and records `{ kind: replace | append, digest }` on the tape's frame
event (Ratio verifies both in replay):

- `Append(text)`: the engine's assembled prompt for the agent's role (what `context.system_default`
  returns: base instructions, safety instructions, policy, memory, skills and workflow layers),
  then `text` as a trusted section, framed by the vector-tested section rule.
- `Replace(text)`: `text` is the whole system prompt, **only for a root or subagent entry from the
  `std` or `user` source** (which includes the packages Imperium ships and files under
  `<config>/harnesses/`, [D7](#d7-package-sources-and-trust)). **Decided (user, 2026-11-29).**
  Plugin, project and path-loaded `project` packages may only `Append`: a `Replace` from one
  fails the turn before any model call, with a notice
  naming the package; it is never downgraded to `Append`, because that would change the digest
  Ratio recorded ([D9](#d9-replace-from-less-trusted-sources)).
- Neither kind changes authority: the tools, mode, rules and floor are enforced at dispatch
  whatever the prompt says.
- The Harnesses packages use `system_append` (Emperor and the workers), so `Append` is the path
  they exercise first; Consul's `@turn` has `context: main` and no system prompt.

### D5. Framing

Imperium frames text itself in three places a Ratio turn sees: `context.append_turn` and
`context.append_task` (the user message and a subagent's brief), tool results appended by dispatch,
and `Append` sections. Each uses one helper per Ratio framing rule, in a new
`imperium-api::framing::ratio` module (defuse, label, `data` block, `task` block, section join),
and a CI test runs the lines of the pinned `conformance/framing/vectors.jsonl` against it (the
vectors file is read from the `ratio-lang` source Cargo fetched, so it is always the pinned one).
The test runs exactly the vector kinds whose helper exists, and lists the kinds it skips:
stage 1 builds `defuse`, `label`, `data` and `task` (what `context.append_turn` and tool results
need) and runs every vector of those kinds; stage 2 adds the section join for `Append` and runs
the `render` vectors' system-join cases. The rest of `render` is Ratio's renderer, tested in
Ratio's CI, and is not reimplemented here.
The native loop moves onto the same helpers in stage 2, so that `native` and `std:default` frame
identically, which Ratio's parity rule (R14) needs. This is the native loop's one deliberate
prompt change in this plan. **Decided (user, 2026-11-29): "Yes, re-baseline."** The evals take
their baselines again after stage 2 merges; the research sessions are told when it does
([D10](#d10-the-native-loops-framing-change)).

### D6. The store journal and rollback

- **One store per agent.** `SessionStore::new(k_store)` when the agent is created, kept for the
  life of the session, given to every turn. After every turn (completed, failed or cancelled)
  the driver calls `take_journal()` and journals the returned lines in order, evictions included,
  before `turn_completed`. Nothing filters them.
- **The session key.** A 32-byte key from the OS generator per session, held in the daemon's
  secret store (the keychain, or the [encrypted file fallback](../10-configuration.md#encrypted-file-fallback-implemented)
  on a server), never in the journal, never sent to any client. Purpose keys come from it with
  BLAKE3 `derive_key`: `k_store` (store seals), `k_chain` (the envelope below), `k_tape` (tape
  redaction digests) and `k_redact` (`[secret: <digest>]` in events).
- **The envelope (Imperium's side of the epoch item).** The records of one turn are journalled as
  one `ratio_store` event: `{ agent_id, epoch, prev, records, mac }`, where `epoch` counts this
  agent's batches from 1, `prev` is the previous batch's `mac` (zero for the first), and `mac` is
  HMAC-SHA-256 under `k_chain` over the agent id, the epoch, `prev` and the BLAKE3 digest of the
  records. The newest `{ epoch, mac }` per agent, the **head**, is written to the secret store
  beside the key after the journal line is flushed.
- **Restore.** On resume the daemon reads the agent's `ratio_store` events, checks the chain from
  epoch 1, and accepts it only when its last batch equals the head, or is exactly one batch past
  the head and chains from it (a crash between the journal write and the head update); it then
  advances the head. A missing head while the journal holds batches (the secret store was cleared
  or replaced) is not a fresh start: it also restores nothing. Any other state (a missing,
  reordered, replaced or truncated batch) restores
  **nothing** for that agent: the store starts empty with a notice ("harness state was discarded:
  the journal does not match its record"). Ratio's own seal still refuses any edited record. So a
  rolled-back journal loses entries; it never brings back an older value or a value without its
  labels.
- **Compaction.** Every 64 batches the daemon may write one batch of `snapshot()` lines as a new
  base (`epoch` continues, `prev` chains), so a long session does not replay every turn's records.
- **Residual.** A process with the user's rights in the `policy` tier can also rewrite the secret
  store. The `os` tier hides the secret store, `<data>` and the daemon's endpoint from commands
  ([permissions plan, stage 0c](permissions-claude-parity.md#stage-0c-the-os-tier-as-the-default)).
- **Asked of Ratio (optional, not blocking).** An optional host-given epoch in the seal domain
  (`ratio-store-2`), so a record cannot be moved between batches inside a journal. Imperium's
  envelope already covers ordering and rollback, so this is hardening, not a precondition.

### D7. Package sources and trust

| Source | Qualified name | Where it comes from | Loaded when | Trust |
| --- | --- | --- | --- | --- |
| Built in | `std:<name>` | `StdRegistry::embedded()`, the `std/` of the pinned release | Always | `std` |
| Shipped by Imperium | `user:<name>` | `harnesses/` of this repository, embedded in `imperium-core` at build time (a `build.rs` like Ratio's), read-only, listed with source `user (shipped)` | Always | `user` |
| The user's | `user:<name>` | `<config>/harnesses/` | Always; a package here replaces a shipped one of the same name | `user` |
| Plugins | `plugin:<plugin>/<name>` | An approved plugin's `harnesses/` | Stage 9: enabled, approved, hash-pinned | `plugin` |
| Projects | `project:<name>` | `.imperium/harnesses/` | Stage 9: the folder is in `ratio.trusted_projects` | `project` |
| Authored | `authored:session/<name>`, `authored:env/<name>` | `write_harness` | Stage 10 | `authored` (contained) |

- **Why shipped packages are `user`.** `std:consul_escalation` loads its critic as
  `user:consul.critic`, and Ratio's `Source` has no host tier: only the library produces `std`.
  Imperium's own packages are installed by the user with Imperium, so they take the user's trust,
  in the lowest layer of the `user` source; the user's folder replaces one by name, as a file in
  `<config>/agents/` replaces a built-in profile (Princeps plan D5). Rejected: copying them into
  `<config>/harnesses/` (writes to the user's configuration and drifts), and a new `host` source
  (a language change for no gain).
- **Loading.** `imperium-core`'s registry implements `ratio::Registry` over these sources and is
  given to `Loader::new(registry, &StdRegistry::embedded())`. Packages are parsed and checked
  when first needed, cached by content hash, and a package with errors is listed with its
  diagnostics and cannot be selected. Selecting one pins its IR hash and every import's
  (`harness_changed`, with the `ratio-lang` version and `IR_VERSION`).
- **Trust sites** follow `ratio.trust` (`ask` by default); headless runs apply it too.
- **What no source can do:** widen `[harness]` or `[ratio]` (the user's configuration sets them;
  an environment's `.imperium/config.toml` can only narrow them, [D15](#d15-ratio-and-harness-keys-in-an-environments-config));
  install, edit or delete a package through a method or a tool; load from outside its root or
  through a link (Ratio's loader).
- **The user's folder is on the floor.** Stage 1 adds `protect_dir(<config>/harnesses)` beside
  the `mods` and `plugins` folders in `imperium-core` `state.rs`, so an agent's write there is
  refused like a write to a plugin (stage 9 extends the floor to the other harness folders).
- **Packages loaded by path** (`--harness <file>.ratio`). **Decided (user, 2026-11-29):** `project`
  trust, except a file under `<config>/harnesses/`, which has `user` trust. "Under" is judged on
  the canonical path: the file's path is canonicalised before the check, and a symbolic link at or
  above the file is refused, so `<config>/harnesses/../x.ratio` is outside and gets `project`
  trust. Stage 1 builds this.

### D8. Harness profiles, the CLI and the RPC surface

- **Profiles.** A harness profile is the Princeps plan's profile (a named-agent file with
  `harness`, `workflow` and `role`) whose `harness` is `ratio:<package>`: a qualified or bare
  package name, resolved by the registry, never fetched. The built-in source gains profiles named
  after the packages in `harnesses/` (`emperor`, `consul`, `aedile`, `apparitor`, `quaestor`),
  each with `harness = "ratio:user:<name>"`. The profile's `model`, `tools` and body keep their
  meaning (narrowing only); a Ratio entry reads the body through `context.system_default`.
- **`--harness` on `imperium run`** takes a profile, a package or a file: a bare name is a
  profile when one has that name, else a package (`std`, then `user`); a qualified name
  (`std:…`, `user:…`) is a package; a path ending `.ratio` is a package of its own root, with the
  trust of [D7](#d7-package-sources-and-trust) (`project`, or `user` under `<config>/harnesses/`;
  user decision). `--subagent-harness` does the
  same for subagents. Princeps plan D7's
  `--profile` becomes an alias of `--harness`, so there is one flag.
- **Settings.** `[harness] select`, `offered`; `[ratio] enabled`, `trust`, `trusted_projects`,
  `secrets`, `secret_paths`, `secret_commands`, `limits`, `authored`, `live_view_rate` (Ratio
  chapter 08), every key `user_only` (permissions plan stage 0b). The user's configuration sets
  them; an environment's configuration is the repository's own `.imperium/config.toml`, so it
  may only narrow them ([D15](#d15-ratio-and-harness-keys-in-an-environments-config)). A
  non-native harness needs `ratio.enabled = true` in the user's configuration, headless runs
  included; tests set it through `--config-home`.
- **Protocol.** Additive, each stage taking the next free minor when it merges: `session.create`
  `harness`, `session.control` `set_harness` (refused while a turn runs, `-32006`),
  `SessionSummary.harness` and `AgentSummary.harness`, `harnesses.list`, `harnesses.check`,
  `harnesses.source`, `harnesses.replay`, and the events `harness_changed`,
  `harness_call_started`, `harness_call_finished`, `harness_site` (streamed only), `ratio_store`,
  `ratio_tape`, `ratio_log`, `ratio_trust`, `ratio_metric`, `ratio_span`, `ratio_event`. No method
  installs, edits or deletes a package. `declassify_conversation` and `session.subscribe`
  `secrets: true` need the desktop app's single-use challenge and are refused to every other
  client, to agents' shells and in unattended sessions.
- **CLI.** `imperium harness list | check | test | replay`, `/harness <name>` in `imperium chat`.
- **`--print-prompt --harness` (request c).** Prints, as JSON and without calling a model: the main
  conversation's system prompt as the entry would see it (the engine's assembled prompt with the
  entry's `main_system` applied, which the checker's constant evaluation gives for a constant
  `system` or `system_append`), the offered tools, the package's name, version, IR hash and closure
  hash, and the built-in prompt texts the package uses (the IR's `prompts` lines). **The Harnesses
  session needs more:** the package's own prompt constants, each of Consul's per-method system
  prompts included (`*_SYSTEM`, `FINDING_RULES`, `PERSONA`, `ROLE`), for Princeps fine-tuning
  data. Hosts cannot read a package's constant values today, so this needs a Ratio API (a
  follow-up request to the Ratio session, [O3](#open-decisions)); once a release has it, the
  printout adds a `prompts.constants` list (name, site, text). Interim: the Harnesses session
  exports them from its scripted-host driver (`harnesses/driver`).
- **Request (b), method sets from a profile.** For evals: the run's user configuration
  (`[harness.settings."user:consul"]` under `--config-home`), answered by `meta.setting` from
  stage 1, or a task-file field read with `eval.task()` (as Consul reads `persona`). For
  profiles (stage 4): a profile gains `harness_settings` (a table of short text values), merged into
  `[harness.settings."<package>"]` for that agent **only when the profile comes from the user's
  own configuration or the built-in source**, never from a plugin or project file, and never for an
  authored package (Ratio refuses that itself). Each value is at most 4 KiB. The package must treat
  it as a choice among names it knows (an allowlist in the package), because a setting can narrow
  what a harness does but never grants authority: the frame's scope does that.
- **Headless JSON (schema version 2, additive):** `harness` (`{ name, version, hash, source }` or
  `{ name: "native" }`), `subagent_harness`, and `ratio` with `metrics`, `scores`, `labels`,
  `expectations`, `trust_sites`, `authored` and `tape` (`{ mode, entries, replayed, diverged,
  redacted }`), per Ratio chapter 08.

### D9. Replace from less trusted sources

Decided by the user (2026-11-29), with no `agents.root_trusted` alternative. See
[D4](#d4-the-main-system-prompt): `Replace` is honoured for `std` and `user` packages only.
A root harness can only be selected by the user, but a plugin or project package can still be a
subagent's harness through an agent file, and `Replace` would remove the engine's safety
instructions from that agent. Prompts are not the security boundary (dispatch is), but the safety
instructions are what keep a model from trying; keeping them for less trusted sources costs
nothing the user chose.

### D10. The native loop's framing change

Decided by the user (2026-11-29): re-baseline. Recorded with [D5](#d5-framing). Alternative
rejected: keep two framings (the native one and a Ratio one), which breaks R14's byte-identical
parity and leaves two sets of rules to defend.

### D15. Ratio and harness keys in an environment's config

An environment's configuration is the repository's own `.imperium/config.toml`
(`imperium-config` `environment.rs`, read in `imperium-core` `state/environments.rs`), so a
repository could otherwise choose or widen the harness that runs it. `EnvironmentConfig::apply`
narrows each key against the user's value and never widens it:

| Key | From an environment |
| --- | --- |
| `ratio.enabled` | May only turn it off (`false`) |
| `ratio.trust` | May only make it stricter (`allow` to `ask` to `deny`) |
| `ratio.limits.*` | May only lower each limit |
| `ratio.secret_paths`, `ratio.secret_commands` | May only add entries to the user's lists |
| `harness.select`, `harness.offered`, `ratio.trusted_projects`, `ratio.authored`, `harness.settings` | Ignored, with one notice per environment naming the key |

Every other `[ratio]` key (`secrets`, `log_level`, `live_view_rate`) is ignored from an
environment in the same way unless a later decision lists it here. Tests: `enabled` in stage 1;
`trust`, `limits`, the secret lists and the ignored keys in stage 4; `harness.settings` in stage
1 (where `meta.setting` is answered).

### D11. One Ratio pin

`harnesses/RATIO_REV` is the shared pin: the Ratio release tag the packages are checked against,
and the tag Cargo's `ratio-lang` dependency names, so a package checked by `ratio check` is the
package the daemon runs. It must be a release tag; it is to be v0.5.1 (or later) once released
(v0.5.0 with the `context` fix, and `meta.setting`). `check-ratio-pin.sh` enforces that Cargo's tag equals
`RATIO_REV` and that `Cargo.lock` holds that tag's commit. Stage 1 depends on the tag being cut
and `RATIO_REV` naming it (today `RATIO_REV` holds commit `449f70e`, which is not a release, and
v0.5.0 is not accepted as the pin because of the `context` rendering fix). A
later bump changes both in one pull request, opened with the Harnesses session.

### D12. Tapes are files, the journal refers to them

Each turn's tape is written by Imperium as `<id>.agents/<agent>/tapes/<turn>.jsonl.zst` (zstd,
refused on read past Ratio's `MAX_TAPE_BYTES` inflated, as the spike does), and the journal gets
one `ratio_tape` event with the file name, its BLAKE3 digest, the `ratio-lang` version,
`IR_VERSION` and `TAPE_VERSION`. Labelled values in the tape are named by their `k_tape` digest
only. A tape whose digest differs from its event, or whose versions differ from the running
library's, is refused for replay, naming both. Ratio chapter 08 describes `ratio_effect` events in
the journal instead; the protocol surface is Imperium's to decide, and keeping the bulk out of the
journal keeps resume and client catch-up fast. `ratio_effect` remains available to clients that
ask for it in `harnesses.replay`.

### D13. Resume

- **At a turn boundary** (the normal case): a resumed session reads each agent's pinned harness
  from its last `harness_changed`, restores its store ([D6](#d6-the-store-journal-and-rollback)),
  and continues with the conversation the engine saved. A pin whose `std:` hash the running library
  no longer ships is a pin miss: a notice, and `native` until the user re-selects. A `user` or
  `plugin` pin recorded under another `ratio-lang` version keeps running, with one notice per
  session (Ratio chapter 10, "Versions").
- **Mid-turn** (a daemon restart while a Ratio turn runs): the turn is marked interrupted, as a
  native subagent cut off by a restart is; its partial tape is kept for diagnosis; nothing is
  re-run automatically, so no tool call is repeated. The store's records of an interrupted turn
  are not journalled (the evaluation never finished), so the store resumes at the last completed
  turn. Resume by replay is Ratio's optional stage 27 ([stage 16](#stage-16-optional-resume-by-replay-27)).

### D14. Security bindings

- **Harness output is untrusted.** A Ratio entry's reply, its events, its logs and an authored
  package's source are model-made data: shown as plain text, never as markdown links or HTML;
  never treated as the user's words; framed as data wherever they enter another agent's context.
  An authored harness's results are forced untrusted by Ratio (`C0045`) and its errors rewritten.
- **No widening.** The session frame's scope is built from the agent's effective authority
  ([D2](#d2-how-the-host-maps-onto-the-agent-loop)); `open_frame` checks every child against
  Imperium's own record of its parent, never the `FrameCtx` Ratio passes in; dispatch checks the
  frame's `CallScope` before its own checks; a subagent harness is bounded by its parent's mode,
  rules, budgets and the spawning frame's attenuation; a profile narrows and never widens.
- **The floor and `user_only` stay authoritative.** Every tool call from a program passes the
  same steps as a model's call ([what Imperium keeps on top](permissions-claude-parity.md#what-imperium-keeps-on-top)):
  configuration refusals, profile narrowing, deny rules, plan mode, agent installs (asked every
  time, never covered by `ratio_approval`), the safety floor, capped turns, `user_only` and bridged
  requests, ask rules, then allows. `session.request_approval` and `declassify` go to the user and
  are refused unattended; they never approve a floored or `user_only` call.
- **Isolation.** Commands from a program run in the session's tier; in a headless run every
  command, the read-only set included, runs only in the throwaway sandbox, and is denied when none
  is available. No harness setting, `with` block or profile changes the tier.
- **Labels.** `ratio.secrets.enabled` is off by default (no value is ever labelled). When on: the
  host refuses a labelled request to a hosted model or embedder, a labelled argument to a sink tool
  (from the per-call flag and from the values themselves, without relying on Ratio's guard), and a
  labelled `session.emit`; never sends labelled text to a hosted tokenizer; labels the results of
  secret paths, secret commands and private memory; redacts labelled values as `[secret: <digest>]`
  in every event, result and tape that leaves the daemon; and journals labels with the store and
  the conversations.
- **Resource bounds.** Ratio's limits (steps, heap, call depth, depth, width, tool calls) are set
  from `[ratio] limits` within Ratio's maxima; the evaluation yields every 1,000 steps, so one
  harness cannot starve the daemon's runtime (Ratio's stage 6 test). Child processes keep the cap
  units of [resource caps](resource-caps.md).

## Stages

Each stage is one pull request against `experimental` (about 800 changed lines of code and tests,
documentation on top), CI green, behind `ratio.enabled = false`. A stage that changes the protocol
takes the next free minor at merge. Ratio stage numbers are in brackets.

### Stage 1: Consul headless on a scripted model [13, first slice]

- Objective: the smallest end-to-end slice. `imperium run --headless --json --harness consul`
  runs Consul's `@turn` entry through the agent loop against a scripted endpoint. No tool runs in
  this stage: `call_tool` answers `Unsupported` until stage 3, so no command can run before the
  headless sandbox exists.
  - The `ratio-lang` dependency at the shared pin (the release tag in `harnesses/RATIO_REV`),
    `deny.toml`'s single allowed git source,
    `scripts/ci/check-ratio-pin.sh` and its CI step ([D1](#d1-where-the-host-lives), [D11](#d11-one-ratio-pin)).
  - `imperium-engine/src/ratio/` from the spike, updated to `HOST_API_VERSION` 3: `generate` and
    `stream` over `Rendered` with the stream bounds and cancel usage of [D3](#d3-models-rendering-and-streaming),
    `count_tokens(Rendered)`, `resolve_model`, frames (with the frame settings a package declares,
    such as Consul's `with { permissions: { mode: plan } }`, met against the parent's), approvals
    (denied unattended), `emit`, `wall_clock` with the local offset, `seed` from the OS generator,
    `timer`.
  - `operate` for **every engine operation (a `Host::operate` family) in Consul's prepared
    program**, not tool calls: every tool call in stage 1 (`call_tool`, such as
    `tools.web_search`) answers `Unsupported`. The operations are derived from the
    program and not from a hand list. At `harnesses/consul` as moved by #367 that includes
    `context.main`, `context.append_turn` and `context.append_assistant` (an append-only main
    conversation, no `model.chat` yet), `eval.task`, `eval.label`, `eval.metric`
    (`main.ratio`, line 95), `eval.is_headless`, `session.info`, `tools.has` and `model.window`
    (request d), and, at the shared pin, `meta.setting` (request b): answered from
    `[harness.settings."<package>"]` of the user's configuration only (an environment's is ignored,
    [D15](#d15-ratio-and-harness-keys-in-an-environments-config)), at most 4 KiB, `none` when unset,
    never for an authored package, recorded on the tape. A built-in the program names and this
    stage does not answer fails the stage's test, not a run.
  - The `TurnDriver` seam with the Ratio driver for the root agent ([D2](#d2-how-the-host-maps-onto-the-agent-loop)).
    An entry whose frame has `main_system` fails the turn before any model call, with a notice
    that the main system prompt arrives in stage 2 (no prompt is silently left unapplied).
  - The session key and purpose keys, the per-agent `SessionStore`, `take_journal` after every
    turn, the `ratio_store` envelope with its head, `restore` on resume ([D6](#d6-the-store-journal-and-rollback)).
  - Tape files and the `ratio_tape` event, `--ratio-tape <file>` in record and replay modes
    ([D12](#d12-tapes-are-files-the-journal-refers-to-them)).
  - The registry with `std`, the shipped `harnesses/` and `<config>/harnesses/`, and
    `protect_dir(<config>/harnesses)` ([D7](#d7-package-sources-and-trust)).
  - `--harness <package|path.ratio>` (profiles come in stage 4), path-loaded files with `project`
    trust unless under `<config>/harnesses/` (user decision), and `--model-alias <id>=<spec>`,
    which resolves only to the run's own endpoint (`root`, or `--root-model`'s URL with another
    model id), never to the user's catalogue or another configured endpoint.
  - `BudgetGate` before every call, with the unpriced-hosted refusal under a cost cap.
  - `ratio.enabled` narrowed from an environment's config ([D15](#d15-ratio-and-harness-keys-in-an-environments-config)):
    it may only turn it off.
  - `Finished::notices` as session notices; headless JSON schema version 2 (`harness`, `ratio`).
  - The framing helpers `defuse`, `label`, `data` and `task` ([D5](#d5-framing)).
- Depends on: PR #367 merged; Ratio v0.5.1 (or later) released and `harnesses/RATIO_REV` naming
  it (Harnesses session). Until it is, stage 1 may be built as a draft pull request on v0.5.0 or
  the v0.5.1 candidate commit (D1's pre-release rule), never merged on either.
- Owned paths: `Cargo.toml`, `Cargo.lock`, `deny.toml`, `scripts/ci/check-ratio-pin.sh`,
  `.github/workflows/ci.yml` (the step only), `crates/imperium-engine/src/ratio/`,
  `crates/imperium-engine/src/agent/turn.rs` (the seam), `crates/imperium-api/src/framing.rs`,
  `crates/imperium-core/src/harnesses/`, `crates/imperium-core/src/state.rs` (`protect_dir`),
  `crates/imperium-core/src/eval.rs`, `crates/imperium-cli/src/eval.rs`,
  `crates/imperium-protocol/` (the new events), `crates/imperium-config/` (`[ratio] enabled` and
  its narrowing in `environment.rs`), docs 03, 10 and 12 item 58.
- Acceptance checks (all CI):
  - `cargo test -p imperium-cli --test headless_eval ratio_consul`: the H2 plan fixture runs with
    `--harness consul --model-alias princeps=root`, the reply parses as Consul's critique, and the
    JSON's `harness.hash` equals the registry's IR hash for `user:consul`;
  - a test enumerates the engine operations (`Host::operate` families) of Consul's prepared
    program and drives each one once through `RatioHost`; none answers `Unsupported`; tool calls
    are not in the list, and a `call_tool` answers `Unsupported`; Consul's
    `permissions: { mode: plan }` frame opens with the plan mode met against the session's;
  - headless Consul takes the path without the `precedent` method (its `tools.web_search` call,
    `precedent`'s `tools.web_search` in `harnesses/consul/methods.ratio`, is not made because `eval.is_headless()` is true);
    if a package change ever makes that call, the method fails, is listed in the critique's
    `failed` field and is logged, and no tool runs;
  - the same run with `--ratio-tape t.jsonl.zst` then again in replay makes zero requests to the
    scripted endpoint and prints the same reply; a tape edited by one byte is refused;
  - Ratio's frame cases (`ratio::host_tests::frames`, with Imperium's fixture) pass against
    `RatioHost`; the sink and cancellation cases and `run_all` come with dispatch in stage 3;
  - every vector of the kinds `defuse`, `label`, `data` and `task` passes against the new helpers,
    and the test prints the kinds it skipped;
  - streams: a scripted stream of 65,537 deltas, and one of more than 16 MiB, each end in
    `Failed(ModelFailed, usage)`; a stream cancelled after its third delta ends in
    `End { finish: Cancelled, usage }` with the estimated usage, and the session's budgets are
    charged exactly that usage (a dropped stream is charged its estimate);
  - an entry with `system` or `system_append` fails the turn with the notice and no model call;
  - store: after two turns that write `state` and a `cached` entry forced out by the 1 MiB cap,
    the journal holds both `ratio_store` batches with the `evict` line, and a resumed agent's store
    equals the original's `snapshot()`; dropping, reordering or replacing a batch, truncating the
    journal to its first batch, or deleting the head while batches remain, restores an empty store
    with the notice;
  - an agent's `write_file` into `<config>/harnesses/` is refused in every mode, as one into
    `<config>/plugins/` is;
  - `--harness ./x.ratio` loads with `project` trust and the same file under `<config>/harnesses/`
    with `user` trust; `<config>/harnesses/../x.ratio` loads with `project` trust, and a file
    reached through a symbolic link inside `<config>/harnesses/` is refused;
  - `--model-alias princeps=<a catalogue id>` is refused; only the run's endpoint resolves;
  - `wall_clock().offset_minutes` equals chrono's local offset (a test with `TZ` set on Unix);
  - `--harness consul` without `ratio.enabled = true` in the user's configuration exits with an
    error naming the setting, and so does a run whose environment config sets it to `true` while the
    user's says `false`; an environment's `false` over the user's `true` turns it off;
  - under `--cost-ceiling` a hosted model without a price is refused with `Budget { which: cost }`
    and one priced at 0 is admitted;
  - `model.window` for a model with a reported window returns it, and `none` with nothing known;
  - `meta.setting`: a key in the user's `[harness.settings."user:consul"]` is answered, the same
    key set only in an environment's config gets `none` and a notice, a value over 4 KiB is
    refused when read, an authored package gets `none`, and replay answers from the tape; Consul
    run with a method set there runs only those methods;
  - `scripts/ci/check-ratio-pin.sh` fails on a fixture lock with a `branch`, a `[patch]`, a
    Cargo tag that differs from `RATIO_REV`, or a `RATIO_REV` that is not a release tag.
- Status: 1a merged (#379), 1b merged (#380); 1c in progress (this pull request): the session's
  keys (a secret key per session, its purpose keys by HMAC-SHA-256 of their labels;
  `imperium-core` `ratio_state.rs` keeps the key and each agent's head in the secret store and the
  batches beside the journal, for a session that resumes; an evaluation run keeps them in memory),
  the per-agent `SessionStore` given to every turn, the batch envelope and head with restore and
  rollback (`imperium-engine` `ratio/store.rs`), `--ratio-tape` record and replay (protocol 0.80)
  with the tape file's digest, and `meta.setting` from the user's configuration only, answered from
  the tape on replay. **Differences from D6 and D12:** the envelope's digests are SHA-256 and its
  MAC and key derivation HMAC-SHA-256 (Ratio's own, with no new crate), not BLAKE3; store batches
  and tapes are files, not `ratio_store` and `ratio_tape` journal events, so the session-event
  protocol is unchanged until clients show them (stage 12); a batch carries a `chain` id, and a
  discarded store starts a new chain; the tape file is plain JSON Lines with a digest header, not
  zstd; the resumable-session path (`ratio_state.rs`) is built and tested but reached only when a
  harness can be selected for a session (stage 4).
  **Found against Ratio v0.5.1 (reported to the Ratio session):** a replay of Consul's H2 turn
  diverges at the fifth method's frame ("opened with other budgets than on the tape", on every
  OS): the frame opens after sibling model calls finished, and the replay's budget room differs
  from the recording's, apparently because a replayed call's usage is not restored to the
  ledger. The tape acceptance check therefore runs on a one-call harness until Ratio fixes it;
  Consul's record and replay is re-added with that release.
- Outcome: in progress. Differences from this plan found so far: `harnesses/RATIO_REV` holds the
  release's commit (`889cc32`), not the tag, so `check-ratio-pin.sh` checks that the Cargo tag's
  release is that commit; Consul's program has no `session.info` (and no host can build its
  `PermissionMode` value), and `eval.task` answers none because Ratio has no public constructor
  for a `Json` value (a Ratio API request); Consul reads no method-set setting, so "Consul run
  with a method set there runs only those methods" cannot be tested until the package reads one;
  the headless JSON is already at schema version 2 (the sandbox block, #375), so its Ratio fields
  will be version 3; temperature is not sent (the chat request seam has none until stage 2).
- Handoff notes: measure the clean release build time of `imperium-core` with and without the
  dependency (D1's revisit trigger). Tell the Harnesses session when it merges: H2 can then run
  `uv run eval --backend imperium --harness consul`.

### Stage 2: Conversations, chat, the main system prompt and models [13, rest]

- Objective: multi-conversation support with handles, forks and rollback within the turn; safe
  points (steering, background notices, mid-turn compaction) inside `chat`; `Host::chat`;
  conversation labels and their journal event; the chained conversation digest; `main_system`
  ([D4](#d4-the-main-system-prompt)) with its tape record, replacing stage 1's refusal; the
  `render` vectors' system-join cases against the section helper; deadlines as request timeouts; the model
  request seam (`response_format`, `tool_choice`, logprobs, image parts, the completions route);
  the native loop on the vector-tested framing helpers ([D5](#d5-framing)); main-conversation
  streaming to clients; harness agents (ephemeral records, `harness_call_*` events).
- Depends on: stage 1.
- Owned paths: `imperium-engine` `agent/turn.rs`, `agent.rs` (conversation handles),
  `agent/prompts.rs` (`system_default(role)`), `compact.rs`, `ratio/`; `imperium-models` chat
  requests; `imperium-protocol` events; docs 03 and 04.
- Acceptance checks (CI): over random append and rollback sequences the digest chain equals a full
  recomputation; `Append` puts the assembled prompt then the section, `Replace` from a `user`
  package replaces it, and one from a plugin package fails the turn with no model call; both
  digests replay; the scripted endpoint sees `response_format` for a schema call and none for an
  `ncm:` row; a request past its deadline is cut at the deadline; the native loop's existing
  prompt snapshot tests are updated in this pull request only for the framing change, with the
  diff listed in its description; `context.append_user` and a `model.chat` or `model.chat_as`
  with `instructions` answer `Unsupported` (no model call, the conversation unchanged) until
  Ratio's public render function is in the pin, and from then on are rendered only through it;
  in both cases a test with an included untrusted `context` checks that the scripted endpoint
  never receives it as prior user or assistant turns, only inside a data frame.
- Status: pending.
- Handoff notes (Prompt rendering): ask the Ratio session to confirm the public render
  function's name and release; record it here, and bump the pin with it.
- Handoff notes: the user decided to re-baseline (D10): when this merges, tell the research and
  Harnesses sessions that native-loop prompt hashes changed and the evals take their baselines
  again.

### Stage 3: Dispatch on any conversation [14]

- Objective: dispatch of a model's calls on a given conversation, preserving call and result
  pairing; `CallScope` checked before every other check; structured outcomes (`ok`, `failed`,
  `denied { by }`, `blocked { hook }`); `tools.dispatch`, `dispatch_all`, `refuse`; compaction
  calls (local only for labelled conversations); secrecy checks at dispatch from the per-call flag;
  the class table, abortable dispatch, the drain clamps (MCP `timeout_s`, browser tools) and
  atomic approve-or-withdraw in the broker. Milestone: `--harness emperor` runs headless with
  native subagents.
- Depends on: stage 2; the [headless-sandbox plan](https://github.com/Densetsu152637/Imperium-AI/pull/369)
  (#369) stage 1 merged, because `call_tool` first runs commands here.
- Owned paths: `imperium-engine` `agent/tools.rs`, `agent/parallel.rs`, `ratio/gate.rs`;
  `imperium-policy` (the decision on a `CallScope`); `imperium-core` approvals; docs 03 and 05.
- Acceptance checks (CI): one test per permission path, each the twin of a native-loop test
  (deny rule, ask rule, plan mode, the floor in every mode, `user_only`, agent installs, capped
  turns, bridged calls, the `acceptEdits`, `full` and `dontAsk` modes, a tool the agent's profile
  removed, a path outside the grants, the session's isolation tier applied to a command, and a
  headless command denied when no throwaway sandbox is available); Ratio's whole contract suite
  (`ratio::host_tests::run_all`, sinks and cancellation included) against `RatioHost`; a frame
  forged wider than Imperium's record is refused at `open_frame` and at dispatch; labelled
  arguments are refused with the guard bypassed; the cancellation cases (abort, abandon, drain
  bound, deadlines, withdrawal, session stop); a headless
  `--harness emperor` run on the scripted endpoint dispatches only reads and `update_plan` until
  Consul's critique is in the conversation, and denies every command outside the throwaway
  sandbox.
- Status: pending.

### Stage 4: Harness profiles, selection and the daemon surface [18]

- Objective: `ratio:` harnesses in profiles and the built-in profiles for the shipped packages
  ([D8](#d8-harness-profiles-the-cli-and-the-rpc-surface)); `--harness <profile|package|path>` and
  `--profile` as its alias; `session.create` `harness`, `set_harness` at a turn boundary, pinning
  and re-selection with the diff; `[harness]` and `[ratio]` settings, all `user_only`;
  `harnesses.list`, `check`, `source`; `--print-prompt --harness` (request c); redaction at the
  daemon boundary with `k_redact`; `SessionSummary.harness`; hooks' `harness` field; the CLI's
  `imperium harness list | check | test`; profiles' `harness_settings` for `meta.setting`
  (request b, moved here from stage 11).
- Depends on: stage 2 (`--print-prompt --harness` and profiles need the main system prompt);
  Princeps plan stage 4 (or carries its mechanism, see assumptions); permissions plan stage 0b for
  the `user_only` class.
- Owned paths: `imperium-core` `harnesses/`, agent-file parsing and the built-in profile source,
  `config.set` handling; `imperium-protocol`; `imperium-cli`; `imperium-extensions` hook payloads;
  docs 03, 06, 10 and 12 items 58 and 67.
- Acceptance checks (CI): `--harness consul` and `--harness user:consul` give the same hash;
  `<config>/harnesses/consul/` replaces the shipped package and `harnesses.list` shows which one
  runs; a changed package file does not take effect until re-selected; a model cannot name a
  package outside `harness.offered`; `config.set ratio.enabled` from an agent, a mod frame, a
  paired phone or the MCP bridge is refused; `--print-prompt --harness emperor` prints the
  assembled prompt followed by Emperor's `system_append` text, the offered tools, the IR and
  closure hashes and the `prompts` lines, and makes no model call; no labelled value leaves the
  daemon unredacted to a client that did not ask, and never to a paired phone; an environment's
  config ([D15](#d15-ratio-and-harness-keys-in-an-environments-config)) can make `ratio.trust`
  stricter but not looser, lower a limit but not raise one, add to `secret_paths` and
  `secret_commands` but not remove an entry, and its `harness.select`, `harness.offered`,
  `ratio.trusted_projects` and `ratio.authored` are ignored with a notice; a user profile's
  `harness_settings` (`methods = "warrant,defeater"` for Consul) reaches `meta.setting` for that
  agent only and Consul runs only those methods, while a plugin or project profile's is ignored
  with a notice and a value over 4 KiB is refused when the profile loads.
- Carried from stage 1c's review: call `ratio_state::forget_session` when a session is deleted
  (`imperium-core` `state/sessions.rs`), so its Ratio key and heads leave the secret store; walk a
  `DiskPackage`'s folders by handle (`openat` with `O_NOFOLLOW`, and the Windows equivalent)
  instead of by path; and a per-user tape key, or a key commitment in the tape, so redaction
  digests in a headless tape verify across runs (each run's key is its own today).
- Carried from stage 1b's review: a combined registry, so a package loaded by path or from
  `<config>/harnesses/` can import other `user:` packages (stage 1b's registry serves one package
  at a time, with `std:` beside it).
- Carried from stage 1b's review: harness turns emit a `ModelCallCompleted` event per model call
  (stage 1b reports the turn's usage once, in `TurnCompleted`), and a model reached through an
  alias is priced from its own card, not the root model's.
- Status: pending.

### Stage 5: Headless evaluation, complete [19]

- Objective: `--subagent-harness`, `--force-subagent-harness`, `--ratio-tape-mode record | replay |
  lenient | full`, `--flag ratio.<limit>=<n>` (lowering only), `ratio.trust` in runs,
  `--subagent-replay` consulted before the tape, the rest of schema version 2, `imperium harness
  replay <session> <turn>` and `harnesses.replay`.
- Depends on: stages 3 and 4.
- Owned paths: `imperium-cli` `eval.rs` and `eval/`; `imperium-core` `eval.rs` and
  `eval/record.rs` (the redaction of the recorded requests and reply); docs 03.
- Acceptance checks (CI): record then replay through the CLI for Consul and Emperor; `lenient`
  falls through to the endpoint on a mismatch and lists the key in `diverged`; a raised limit flag
  is refused; a labelled value in a headless tape is named by its digest only; with secrets on, a
  labelled value in `EvalResult`'s `first_request`, `last_request` and `last_reply`
  (`imperium-core` `eval.rs` and `eval/record.rs`) is printed as its `k_redact` digest.
- Status: pending.
- Handoff notes: tell the research and Harnesses sessions the flags are live (H2b with methods in
  the task file).

### Stage 6: Agents and the worker harnesses [15]

- Objective: `agents.*` gated by tool names; `@task` entries; per-task budgets carved from frames;
  cancelling a running subagent; writer worktrees and `agent_merge`; secrecy on briefs and
  questions; `spawn_agent`'s `harness`, `prompt` and `workflow` fields (schema status `planned`
  until built, and the Emperor training data told of the change).
- Depends on: stage 3.
- Owned paths: `imperium-engine` `agent/delegation.rs`, `agents.rs`, `ratio/ops.rs`;
  `imperium-protocol` `schemas/tools/spawn_agent.json`; docs 03 and 06.
- Acceptance checks (CI): delegation limits and rules refuse as the native engine does; a child's
  budget never exceeds its carve; a cancelled running subagent stops and is reported; Aedile,
  Apparitor and Quaestor each run one scripted task as a subagent of Emperor; a `Question` raised
  by a worker reaches the dispatcher; headless twins, matching the
  [headless-sandbox plan](https://github.com/Densetsu152637/Imperium-AI/pull/369) (#369): in an
  eval session a write-access subagent gets no worktree and no branch in the host repository and
  shares the session's folder, `agent_merge` is refused because there is nothing to merge, and a
  subagent's command runs only in the throwaway sandbox or is denied.
- Status: pending.

### Stage 7: Memory and session built-ins [16]

- Objective: `memory.*` (private entries as a secret source), `session.*` with pseudo-tools,
  `ratio_approval`, `declassify`, checkpoints, branches, rewinds, and the command rule for secret
  paths.
- Depends on: stage 3; the "safe_git filter fix" pull request, #373 (for the headless twin test).
- Owned paths: `ratio/ops.rs`, `imperium-memory`, `imperium-policy` floor parsing; docs 05 and 17.
- Acceptance checks (CI): one engine test per built-in group; pseudo-tool rules apply;
  `ratio_approval` never approves a floored, `always_asks` or `user_only` call; headless twins:
  checkpoints, branches and rewinds in an eval session act only on the throwaway copy, or are
  denied when there is none (this twin depends on the "safe_git filter fix", the separate pull
  request #373 that disables `filter.*` drivers in `safe_git`).
- Status: pending.

### Stage 8: Context and tool built-ins [17]

- Objective: `context.*` extras (pins, artefacts, chunks), every `tools.*` built-in including
  `browser_screenshot` and `eval.run_tests`, `tools.install_extension` as an agent-origin install,
  read-only MCP tools from the user's configuration only, and the read-only command classifier.
- Depends on: stage 3.
- Owned paths: `ratio/ops.rs`, `ratio/gate.rs`, `imperium-web`, `imperium-mcp` configuration,
  `imperium-policy`; docs 05.
- Acceptance checks (CI): `tools.install_extension` asks on every install in every mode, with an
  allow rule present, in auto mode and after an earlier approval, is not covered by
  `ratio_approval`, stays withheld until the desktop approval, and is refused unattended; a
  compound or redirected command line is `drain`; a read-only MCP flag from a project file is
  ignored; headless twin: `eval.run_tests` in an eval session runs only in the throwaway sandbox,
  or is denied when there is none.
- Status: pending.

### Stage 9: Floor and plugin gates [20]

- Objective: the safety floor on file-tool paths for `<config>/harnesses/`, plugins' and projects'
  `harnesses/` and the authored areas; a plugin with harnesses counts as code-running (withheld,
  approved through the existing challenge, pinned by content hash, withheld again on update);
  agent files from plugins and projects restricted to their own source or `harness.offered`;
  `ratio.trusted_projects`.
- Depends on: stage 4.
- Owned paths: `imperium-policy` floor, `imperium-extensions` plugin gate, `imperium-core`
  registry; docs 05 and 06.
- Acceptance checks (CI): a write to a harness folder asks every time in every mode and is refused
  under `dontAsk`; an unapproved plugin's harnesses do not load; an update is withheld again; a
  project's harnesses load only when the folder is trusted.
- Status: pending.

### Stage 10: Authored and offered harnesses [21]

- Objective: `write_harness` and `run_harness` (arguments decoded deep-`Untrusted` with
  `decode_arguments` for every source, harnesses that are not `offerable` refused by name),
  authored areas and their qualified names, the contained tier (pinned model, provider-side tools
  off), caller-tier approvals keyed by closure hash and scoped to authority, `harness_authored`
  and `harness_approved` events; `is_authored` and `closure_hash` from the library.
- Depends on: stages 6 and 9.
- Owned paths: `imperium-core` authored storage, `ratio/ops.rs` (`meta.*`), `imperium-protocol`
  tool schemas; docs 05 and 06.
- Acceptance checks (CI): a contained harness cannot write, run commands, reach the network, use
  provider-side tools or see secrets; a route that cannot disable provider tools is refused; a new
  closure hash or a wider authority asks again; self-use never exceeds the caller; **Ratio's
  critic's test**: a trusted `user:` harness that loads an authored harness through `meta.harness`
  sees that harness's errors rewritten and its results untrusted (a trusted sink refuses them).
- Status: pending.

### Stage 11: `meta.setting` and profile harness settings (folded into stages 1 and 4)

- Objective: none left. Revision 1 planned this stage for after the Ratio release that ships
  `meta.setting`. The shared pin brings it (v0.5.0 has it, and so will v0.5.1; checked again for v0.5.0), so it
  moves earlier:
  the `meta.setting` answer and its tests are in [stage 1](#stage-1-consul-headless-on-a-scripted-model-13-first-slice),
  and profiles' `harness_settings` (merged only from the user's own or built-in profiles, never
  plugin or project ones) are in [stage 4](#stage-4-harness-profiles-selection-and-the-daemon-surface-18).
  The number is kept so later stages keep theirs.
- Status: folded (revision 3).

### Stage 12: Security-relevant clients and the live view [22]

- Objective: the desktop's approval dialogs (authored caller tier with the whole closure, diffs and
  summary, untrusted rendering; plugin-harness approval), redacted values in the clients, the
  labelled-conversation banner with its recovery paths, and the live harness view
  (`harnesses.source`, `harness_site` subscription and throttling, replay stepping).
- Depends on: stages 4 and 10.
- Owned paths: `apps/desktop/src/` (new panels), `imperium-protocol` TS types; docs 07.
- Acceptance checks (CI): client tests against recorded event streams: authored source never
  rendered as markdown or links; redacted values stay redacted; at most 20 statement sites per
  second per frame and the latest position always shown.
- Status: pending.

### Stage 13: Parity suite and the built-in packages [23]

- Objective: the parity suite of Ratio chapter 08 (R14): with the default configuration, `native`
  and `std:default` on every recorded headless task give byte-identical request bodies, the same
  tool calls, replies and journal events, with the listed exclusions; item 64's scenarios through
  `std:consul_escalation` with `user:consul.critic`.
- Depends on: stages 5 and 6.
- Owned paths: `crates/imperium-cli/tests/` (the suite), `.github/workflows/ci.yml`; docs 03 and
  12 item 64.
- Acceptance checks (CI): the suite on every pull request; item 64: each kind of rejection, per
  task, within a turn; takeover continues the conversation; an independent critic after takeover; a
  plan critique before execution when `update_plan` arrives alone; a question reaches the
  dispatcher.
- Status: pending.

### Stage 14: Security review and hardening [24]

- Objective: one independent review across both repositories (Ratio's chapter 07 gate) after
  stages 1 to 13: the engine bindings, gates, authored harnesses, dialogs, the live view, redaction,
  the store envelope and key handling; fixes; limit tests; default limits from measurements.
  `ratio.enabled` may default to true only after this stage, by the user's decision.
- Depends on: stages 1 to 13.
- Owned paths: as the findings require.
- Acceptance checks: the review's regression tests in CI; the review record linked here.
- Status: pending.

### Stage 15: Remaining clients and the default switch [25, 26]

- Objective: the harness picker, Agents panel rows for harness agents, the authored list; after one
  release cycle of opt-in use with the parity suite green, `harness.select` defaults to
  `std:default` (the user's decision, R14), with `native` selectable for one more release.
- Depends on: stages 12, 13 and 14.
- Owned paths: `apps/desktop/src/`, `imperium-config` defaults; docs 07, 10 and 12.
- Acceptance checks (CI): client tests against recorded streams; the parity suite on every pull
  request.
- Status: pending.

### Stage 16 (optional): Resume by replay [27]

- Objective: after a daemon restart mid-turn, re-run the entry from the journal's tape to rebuild
  the interpreter state, then continue live (needs Ratio's side first).
- Depends on: stage 5; Ratio's resume-from-tape release.
- Acceptance checks (CI): a restart mid-turn resumes without a duplicate tool call.
- Status: optional.

Code mode calling harnesses (Ratio stage 28) waits for the user's decision on Ratio Q9 and code
mode's own security review; it is not staged here.

## Risks

- **Ratio's API moves before 1.0.** Each bump can break the host. Mitigation: the compile-time
  `HOST_API_VERSION` assertion, the contract suite in CI, and a draft bump pull request against
  every candidate Ratio commit that changes a version (Ratio's own rule).
- **The engine seams touch the native loop's largest files** (`agent/turn.rs`, `agent/tools.rs`,
  `agent.rs`). A refactor can change native behaviour. Mitigation: the driver seam leaves the
  native path's code where it is in stage 1; stage 3's twin tests and stage 13's parity suite pin
  native behaviour; native prompt snapshots change only in stage 2, for the framing.
- **Two Ratio pins drift.** Mitigation: [D11](#d11-one-ratio-pin) and `check-ratio-pin.sh`.
- **Label propagation is Ratio's alone.** A label the interpreter drops reaches Imperium unlabelled
  and no host check restores it. Mitigation: secrets off by default; Ratio's propagation tests;
  stage 14's review scope.
- **Which open frame a call belongs to is Ratio's word** (Ratio chapter 10's documented residual):
  a Ratio bug could give a call the scope of another open frame, never a wider one than a frame
  Imperium opened and checked. Mitigation: stage 14's scope.
- **Store rollback in the `policy` tier.** [D6](#d6-the-store-journal-and-rollback) detects a
  journal rolled back on its own, not one rolled back together with the secret store. Mitigation:
  the `os` tier default (permissions plan stage 0c); Windows stays exposed until its `os` tier.
- **Journal growth.** Store batches are bounded (1 MiB of cache records and one state per package
  each turn); tapes are files. Mitigation: D6's compaction.
- **The framing change shifts eval baselines** ([D10](#d10-the-native-loops-framing-change)).
  Accepted by the user (re-baseline). Mitigation: the old and new prompt hashes recorded in stage
  2's description, and the research sessions told when it merges so the evals re-take baselines.
- **A slow or looping harness.** Mitigation: Ratio's step, heap and width limits, the 1,000-step
  yield, `BudgetGate`, the run's `--timeout-s`, and cap units for every child process.
- **Princeps cannot follow schemas** (no `response_format` on `ncm:` rows). Mitigation: Ratio
  validates and repairs; the Harnesses packages already parse plain text where they must.

## Open decisions

Each has a recommendation; the plan proceeds on it unless the user or the owning session decides
otherwise. O5, O8 and O11 were decided by the user on 2026-11-29.

- **O1. Where the host lives.** Recommendation: the engine module tree of
  [D1](#d1-where-the-host-lives), no cargo feature. Revisit if the build-time measurement of stage
  1 exceeds 20 %.
- **O2. The epoch item (joint with Ratio).** Recommendation: Imperium's chained envelope with the
  head in the secret store ([D6](#d6-the-store-journal-and-rollback)) now; ask Ratio for the
  optional epoch in the seal domain as hardening, not as a precondition. A missing head with
  batches in the journal restores nothing, like any other mismatch.
- **O3. What `--print-prompt --harness` prints.** Recommendation: the entry's system prompt as
  applied, the tools, the hashes and the IR's `prompts` lines ([D8](#d8-harness-profiles-the-cli-and-the-rpc-surface)).
  **Answered by the Harnesses session (2026-11-29): not enough.** It needs the package's own
  prompt constants too, each of Consul's per-method system prompts included, for Princeps
  fine-tuning data. That needs a Ratio API that lists a package's constant text values (a
  library change, so a follow-up request to the Ratio session, then a release and a bump here);
  `--print-prompt --harness` adds them when it lands. Interim: the Harnesses session exports them
  from its scripted-host driver.
- **O4. Method sets (request b).** Recommendation: `meta.setting`, in the shared pin, answered from
  the user's configuration from stage 1 (evals set it under `--config-home`, or keep using a
  task-file field through `eval.task()`), and from user and built-in profiles' `harness_settings`
  from stage 4.
- **O5. `Replace` from plugin and project packages.** **Decided (user, 2026-11-29):** refused. Only
  `std` and `user` packages may `Replace`; others may only `Append`, or the turn fails with a
  notice ([D9](#d9-replace-from-less-trusted-sources)). No `agents.root_trusted` alternative.
- **O6. Shipped packages' source.** Recommendation: the lowest layer of `user`
  ([D7](#d7-package-sources-and-trust)); no new Ratio source.
- **O7. Tapes as files.** Recommendation: files with a digest event ([D12](#d12-tapes-are-files-the-journal-refers-to-them)),
  reported to the Ratio session as a difference from chapter 08's `ratio_effect` wording.
- **O8. One framing for both loops.** **Decided (user, 2026-11-29): "Yes, re-baseline."** The
  native loop moves onto the vector-tested helpers in stage 2 ([D10](#d10-the-native-loops-framing-change)),
  and the evals take their baselines again after that stage.
- **O9. `--harness` versus `--profile`.** Recommendation: one flag, `--harness`, taking a profile,
  a package or a file, with `--profile` as its alias ([D8](#d8-harness-profiles-the-cli-and-the-rpc-surface)).
  The Princeps plan's D7 follows this plan for the flag.
- **O10. `ratio.enabled` for headless runs.** Recommendation: required, like every other use, with
  no per-run override, so an agent's shell cannot start a harness the user has not enabled; tests
  use `--config-home`. An environment's config can only turn it off
  ([D15](#d15-ratio-and-harness-keys-in-an-environments-config)).
- **O11. Trust of packages loaded by path** (`--harness <file>.ratio`). **Decided (user,
  2026-11-29):** `project` trust; a file under `<config>/harnesses/` gets `user` trust
  ([D7](#d7-package-sources-and-trust)).
