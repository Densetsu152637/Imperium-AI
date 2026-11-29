# Plan: Imperium Cloud, one key and centralised billing

Revision: 2026-11-29, revision 1 (first draft). Written against `experimental` at `6ea464bb`.
Roadmap [item 70](../12-roadmap.md#next-in-order). Status: planned (no stage started). The
business and legal prerequisites in [section 4](#4-business-and-legal-prerequisites-open) are
open, and nothing paid goes live until they are settled.

The user decided (2026-11-29): "I think imperium would greatly benefit from the centralised
billing model and single-key usage. Plan for this to be consolidated." **Imperium Cloud** is an
opt-in hosted service. One Imperium key and one prepaid balance reach hosted models from many
providers through one OpenAI-compatible gateway, the way OpenRouter works. The cloud services
live in a new private repository (called `Imperium-Cloud` here; the name is
[O10](#o10-repository-shared-types-and-names)). The app side lives in this repository.

Imperium stays local-first. Princeps on `ncm-server`, llama.cpp and vLLM stay the defaults.
Nothing in this plan contacts Imperium Cloud until the user signs in, and local use never needs
it.

## Header

- **Goals** (each boolean, with how it is checked):
  - G1. With no `[endpoints.<name>]` of kind `imperium` and no sign-in, the daemon makes no
    connection to any Imperium Cloud host. Checked by a test that runs a full session with a
    deny-all egress recorder (stage C2) and by the CI grep in stage C6.
  - G2. A user who signs in can run a session on `imperium:<model>`, with streaming, tools and
    reasoning effort, using only the one Imperium key. Checked by the fake-gateway end-to-end
    test (stages C2 and C3), then the staging smoke test (stage C7).
  - G3. The Imperium key never appears in `config.toml`, a transcript, a log, an event or an
    error. Checked by the redaction tests of stage C3.
  - G4. No agent can sign in, sign out, raise a cap, buy credits or change a data policy. Checked
    by the gate tests of stages C3 and C5.
  - G5. A request can never spend past the account's balance or any cap, even with many requests
    racing. Checked by the ledger concurrency tests of stage K1 and the client cap tests of
    stage C5.
  - G6. No prompt or response content is stored by Imperium Cloud by default. Checked by the
    no-content logging tests of stage K1 and the observability review of stage K6.
- **Scope:** the `imperium` endpoint kind, sign-in, key handling, catalogue, usage, balance and
  caps in the app; the cloud gateway, adapters, key vault, accounts, ledger, payments, abuse
  controls, admin console and observability; privacy, security and the launch prerequisites.
- **Non-goals:** making Imperium Cloud a default or a requirement; hosting Princeps or any local
  model in the cloud; syncing sessions, memory or files through the cloud (that is
  [19](../19-sharing-and-sync.md)); hosted web search (search stays on the local SearXNG);
  subscriptions or postpaid billing in the first release; a mobile purchase flow; training on
  user traffic, ever.
- **Assumptions:** the user owns the business and legal decisions and will create the private
  repository, the payment processor account and the hosting account. This plan creates none of
  them. Provider terms quoted below were read on 2026-11-29 and change often; each is re-read at
  the [launch gate](#stage-k8-launch-gate).
- **Relevant paths (this repository):** `crates/imperium-config/src/settings.rs`
  (`EndpointSettings`, its `kind`), `crates/imperium-config/src/endpoints.rs`,
  `crates/imperium-config/src/budgets.rs`, `crates/imperium-config/src/secrets.rs`,
  `crates/imperium-core/src/budgets.rs` (`CallGate`, `check`), `crates/imperium-core/src/openai/`,
  `crates/imperium-models/src/` (Chat Completions client, SSE), `crates/imperium-core/src/app_identity/`
  (the desktop-app gate), `crates/imperium-core/src/rpc/`, `crates/imperium-policy/src/permissions.rs`
  (the safety floor), `crates/imperium-protocol/`, `apps/desktop/`.
- **Related docs:** [04 routing](../04-models-and-routing.md#routing),
  [04 reasoning effort](../04-models-and-routing.md#reasoning-effort),
  [04 cost accounting](../04-models-and-routing.md#cost-accounting),
  [10 budgets](../10-configuration.md#budgets), [10 secrets](../10-configuration.md#secrets),
  [05 tools and isolation](../05-tools-and-isolation.md) (the safety floor),
  [02 architecture](../02-architecture.md) (protocol versions). Those documents win on how the
  app works today. This plan wins on what Imperium Cloud adds, until each stage lands and
  folds its part into them.

## Contents

1. [Client side](#1-client-side-imperium-ai)
2. [Cloud side](#2-cloud-side-imperium-cloud)
3. [Privacy and data handling](#3-privacy-and-data-handling)
4. [Business and legal prerequisites](#4-business-and-legal-prerequisites-open)
5. [Security](#5-security)
6. [Stages](#6-stages)
7. [Open decisions](#7-open-decisions)
8. [Sources](#sources)

## Decision record

- **Decision.** Build Imperium Cloud as an opt-in OpenAI-compatible gateway with a prepaid
  ledger of its own, payments through a hosted checkout, and the cloud as the authority on
  balance and caps. The app adds an `imperium` endpoint kind that reuses the Chat Completions
  client, with its caps enforced on both sides. The first cloud slice is **one Rust service**
  (a modular monolith) on one managed Postgres. Its modules sit on the boundaries of the later
  services, and the gateway is split out first, once measurements call for it.
- **Alternatives considered.**
  - *Keep the current design* (users add OpenRouter or providers themselves as
    `[endpoints.<name>]`). It works today and stays. It does not give one Imperium account and
    one bill, which is the user's goal.
  - *Point the `imperium` kind at OpenRouter under Imperium's account* and resell its credits.
    Rejected: OpenRouter's terms forbid using the service for "reselling API access to Models"
    (Terms §7 item 4, updated 2026-08-31, [S3](#sources)).
  - *Bring your own provider keys, held in the cloud.* Rejected as the main mode: it is not
    centralised billing, and it moves the user's keys off their machine for no gain. The app
    already holds such keys locally.
  - *Microservices from day one* (gateway, accounts, ledger, billing, admin as separate
    deployables). Rejected for the first slice: a solo operator would carry the cost of service
    discovery, distributed transactions between ledger and gateway, and several deploy
    pipelines before there is any traffic. The module boundaries keep the split cheap later.
  - *Use the payment processor's own credit balances as the ledger* (Stripe billing credits).
    Rejected as the authority: Stripe burns credits down when an invoice is created at the end of
    the billing period, with real-time burndown only in a private preview ([S8](#sources)). A
    gateway must refuse a request the moment the balance is gone, so the ledger is ours, and
    Stripe only takes the money.
- **Tradeoffs.** One service means one blast radius: a bug in the admin pages runs in the same
  process as the gateway. This is mitigated by a separate host name and listener for the admin
  console, see [stage K5](#stage-k5-admin-console). Our own ledger means our own correctness
  burden, which is mitigated by an append-only design with invariants checked in CI and in
  production.
- **Revisit when:** the gateway needs to scale apart from the rest (p95 added latency over
  25 ms, or CPU-bound relaying); a second region is needed; a provider requires a dedicated
  egress IP or a compliance boundary; or a team rather than one person operates the service.

## 1. Client side (Imperium-AI)

### 1.1 The `imperium` endpoint kind

`EndpointSettings.kind` already names the model client (`openai`, `llamacpp`). A new kind
`imperium` reuses the OpenAI-compatible Chat Completions client and adds the account calls:

```toml
[endpoints.imperium]
kind = "imperium"
base_url = "https://api.<imperium-cloud-domain>/v1"   # default when left out; domain is O15
api_key = { secret = "imperium.cloud" }               # written by sign-in, never by hand
```

- **Model specs** are `imperium:<provider>/<model>`, for example
  `imperium:anthropic/claude-sonnet-<version>`. The part after `imperium:` is the gateway's
  catalogue id, passed unchanged as `model`.
- **What the client sends** is ordinary Chat Completions: `messages`, `tools`, `tool_choice`,
  `stream: true` with `stream_options: {include_usage: true}`, `response_format`, and
  `max_tokens`. Reasoning effort goes out as `reasoning: {"effort": ...}` with `max` included, the
  same form as OpenRouter's in the [effort table](../04-models-and-routing.md#reasoning-effort);
  the gateway maps it to each provider. Two Imperium headers are added:
  `Imperium-Request-Id` (a ULID the daemon makes per call, which the gateway uses as the
  idempotency key, so a retried call is never charged twice) and `Imperium-Data-Policy` (see
  [section 3](#3-privacy-and-data-handling)).
- **What the client reads** besides the stream: the final usage chunk with
  `usage.cost_micro_usd`, the amount the ledger actually charged, which the
  [cost accounting](../04-models-and-routing.md#cost-accounting) records instead of a local price
  lookup. Rows of kind `imperium` take no `[endpoints.imperium.pricing]`; a price there is
  ignored with a warning, since the gateway's charge is the truth.
- **Errors** the client maps: `401` (key revoked: prompts sign-in again, never retried), `402`
  (balance or a cloud cap used up: a budget stop, never retried, never escalated), `429` (rate
  limit: the existing backoff, honouring `Retry-After`), `451` (no provider meets the request's
  data policy or region: reported, never retried with a weaker policy), and `5xx` (the existing
  retry rules).
- **One account per daemon.** `valid_endpoint_id` keeps `imperium` usable as an id; an endpoint
  of kind `imperium` under another id is refused at load, so there is one cloud account per
  daemon and one place to look. Multiple accounts are not a goal.

The account calls live in a new crate `imperium-cloud-api` (wire types, shared with the cloud
repository, [O10](#o10-repository-shared-types-and-names)) and a client module in
`imperium-core`:

| Call | Gateway route | Used for |
| --- | --- | --- |
| Catalogue | `GET /v1/models` (OpenAI-compatible, with Imperium fields) | the model picker |
| Balance | `GET /v1/account/balance` | the panel, the low-balance alert |
| Usage | `GET /v1/account/usage?from&to&group_by` | the Usage panel |
| Caps | `GET /v1/account/limits` | showing the cloud caps; there is no write route for a key |
| Device sign-in | `POST /oauth/device/code`, `POST /oauth/token` | sign-in ([1.2](#12-sign-in-and-key-handling)) |
| Revoke | `POST /v1/keys/self/revoke` | sign-out |

### 1.2 Sign-in and key handling

- **Flow.** Sign-in uses the OAuth 2.0 Device Authorization Grant (RFC 8628, [S12](#sources))
  for the desktop app, `imperium cloud login` and a server. The daemon asks for a device code,
  the app shows the user code and opens the verification page in the system browser (never in
  the app's own Browser panel, which an agent can drive), and the user approves it in a browser
  where they are signed in to their Imperium Cloud account. The token endpoint returns a
  **device key**: an API key bound to this device, named after the machine, with its own caps.
  RFC 8628 recommends the native-app flow (RFC 8252, loopback redirect with PKCE) for capable
  devices; the device flow is kept for all clients in the first release so there is one code
  path, see [O7](#o7-desktop-sign-in-flow).
- **Storage.** The key goes straight into the OS keychain as the secret `imperium.cloud`
  through the existing `SecretStore`, never into `config.toml` (which holds only the
  `{ secret = ... }` reference, written by `save_endpoint`), the data folder, or the logs. On
  Linux without a Secret Service the existing encrypted file fallback applies.
- **Shape.** Keys look like `imk_live_<32 base62>` and `imk_test_<...>`. The fixed prefix lets the
  daemon redact them: a redaction pass masks the pattern in tool output before it enters a
  transcript, in every log line and error, and in exported sessions. `Debug` of the key type
  prints the prefix and last four characters only. The prefix is also what a later secret
  scanning partnership would match (Imperium Cloud would revoke a key found in a public
  repository).
- **Who may call.** New protocol methods `cloud.sign_in_start`, `cloud.sign_in_poll`,
  `cloud.sign_out`, `cloud.status`, `cloud.catalogue`, `cloud.usage`, `cloud.set_limits` and
  `cloud.open_top_up`:
  - `sign_in_*`, `sign_out`, raising a limit, and `open_top_up` are answered only to the desktop
    app installed beside `imperium-core` on the local socket (`require_desktop_app_for`, the
    gate behind plugin approvals and auto-merge) or to a process of the user's own on the local
    socket that is not a descendant of the daemon (the gate behind `session.delete`, so
    `imperium cloud login` works from the user's own terminal). A paired phone, a mod's page, a
    plain token holder and an agent's command get `-32005`.
  - Lowering a limit is answered to any local caller except a paired phone, so an agent may
    tighten its own leash but never loosen it.
  - `status`, `catalogue` and `usage` are read-only and answered to any authenticated client,
    the phone included.
  - In [server mode](../02-architecture.md) `sign_in_*` and raising limits return `-32010` with
    the feature `cloud_sign_in` in the first release
    ([O11](#o11-server-mode-sign-in)).
- **Safety floor.** `imperium cloud login|logout|limits` and `imperium secret set|delete
  imperium.*` join the floor's always-ask list, and `<data>/cloud/` joins its protected paths, so
  an agent's attempt asks the user every time and the `permission_requested` event is marked
  `user_only` (the `imperium mcp-serve` harness then refuses to answer it). The floor is a speed
  bump, not a boundary ([05](../05-tools-and-isolation.md) says so for `web.*`): an agent running
  as the user can read the keychain. That is why the hard limits live on the key, in the cloud,
  where nothing on the machine can raise them (see [5.1](#51-threat-model)).
- **Sign-out** revokes the device key at the gateway first, then deletes the secret and the
  endpoint entry. With no network, the secret is deleted and the revocation is queued and
  retried, and the panel says the key is still valid until it is revoked or the user revokes it
  in the web portal.

### 1.3 Model catalogue

- `cloud.catalogue` fetches `GET /v1/models` when the panel or the picker opens, at most once per
  hour otherwise, and only while signed in. It is cached in `<data>/cloud/catalogue.json`.
- Each entry carries the OpenAI fields plus `pricing` (micro-USD per million input, cached
  input, output and reasoning tokens, as charged to the user, margin included), `context_window`,
  `max_output`, capabilities (`tools`, `vision`, `reasoning`, `prompt_caching`), and `data_policy`
  per provider route (`trains_on_data`, `retention_days`, `zdr`, `regions`).
- **Catalogue rows never enter routing on their own.** The user adds a model to the
  [model table](../04-models-and-routing.md#routing) from the picker, which writes a
  `[[models.catalog]]` row with `location = "cloud"`, the tier the user picks (suggested from the
  catalogue), tags from the capabilities (`vision`, `reasoning`, `no-tools`), and
  `context_window`. So a paid model is only ever reached through a row or a rule the user made,
  and `prefer = "local"` keeps local models first as before.

### 1.4 Usage and balance in the app

- **Settings, Imperium Cloud** (desktop): signed-in account and device name; balance; spend this
  day, week and month; the cloud caps (read from `GET /v1/account/limits`) next to the local
  caps; the data policy; a **Top up** button that opens the portal's checkout page in the system
  browser; **Sign out**; and the disclosure ([3.5](#35-disclosure-in-the-app)).
- **Usage panel:** the existing panel ([07](../07-desktop-ui.md)) gains the gateway's charged cost
  per model for `imperium:` rows. Local records stay the source for the charts; the gateway's
  `usage` call reconciles them, and a gap over 2% is shown as a notice.
- **Alerts:** a low-balance alert at a user-set amount (default 20% of the last top-up), through
  the existing `notify` path and Settings, Notifications.
- **CLI:** `imperium cloud status` and `imperium cloud usage`.

### 1.5 Budgets and hard caps on both sides

Three layers, each able only to make the others stricter:

1. **Cloud caps (authoritative).** Per account and per key: a monthly spend cap, a daily spend
   cap, a per-request cost cap, and a concurrency cap. They are set only in the web portal,
   behind the account's own sign-in with a fresh re-authentication. No API key has a scope that
   can change them. The gateway refuses a request whose worst-case cost would cross any of them
   (`402` with the cap named).
2. **Local hard caps.** `cloud.set_limits` keeps per-day, per-month and per-session spend caps
   for the `imperium` endpoint in `<data>/cloud/limits.json`, written only by the daemon. They are
   not in `config.toml`, because a shell write to that file is not checked by the floor. They are
   checked in `CallGate` before every model call, compaction and subagent spawn on an
   `imperium:` model, from the local records plus a worst-case estimate of the call (prompt
   tokens times the input price plus `max_tokens` times the output price). A used-up local cap
   blocks, like a `block` budget. Only the gate in [1.2](#12-sign-in-and-key-handling) may raise
   one.
3. **Budgets (existing).** `[budgets]` work as today with `scope = "endpoint", target = "imperium"`
   or `scope = "model", target = "imperium:<id>"`, counting the gateway's charged cost. They keep
   their `warn`, `ask` and `block` actions. They are the user's soft controls. Since they live
   in `config.toml`, they are not relied on as the hard limit.

The per-session cap defaults to a small amount, so a runaway loop in one session stops early
([O13](#o13-default-local-caps)).

### 1.6 Interplay with routing, fallback and budgets

- `imperium:` rows are `location = "cloud"` and rank by `prefer` and price like any hosted row.
  Their price for ranking comes from the cached catalogue.
- **Fallback inside the gateway:** one catalogue model can be served by several provider routes.
  The gateway may move to another route of the same model only before the first byte has
  streamed, and only to a route that meets the request's data policy and region. Once a stream
  has started, a failure is returned, never resumed elsewhere.
- **Fallback in the app:** unchanged. A `402` or a local cap is a budget stop. It is never a
  reason for queue-delay skipping or [escalation](../04-models-and-routing.md#routing-extras-implemented)
  to move the task to another paid row: a used-up wallet ends paid work. Escalation stays off by
  default (`routing.escalation_attempts = 0`). A `5xx` follows the existing retry rules.
- **The OpenAI-compatible local API** (`source = "api"`) may use `imperium:` rows like any other,
  and its `source` budgets apply. The local API's token never reaches the gateway.
- **Knowledge agents, compaction and titles** count like any call; title calls use the
  session's model as today and are tiny.

### 1.7 How agents are kept away from billing

| Agent attempt | What stops it |
| --- | --- |
| Call `cloud.sign_in_*`, `sign_out`, raise a limit, `open_top_up` | Desktop-app or user-process gate (`-32005`); no agent tool maps to these |
| Run `imperium cloud login`, `limits`, `secret set imperium.*` in a shell | Safety floor asks every time, `user_only`, so no harness answers it |
| Write `<data>/cloud/limits.json` or the catalogue | Floor-protected path; the daemon also signs the file with a key in the keychain and treats a bad signature as "no cloud calls" |
| Edit `[endpoints.imperium]` or `[budgets]` in `config.toml` by shell | Not reliably caught locally; the cloud caps on the key still hold, and `base_url` changes of an `imperium` endpoint are refused unless they match the built-in host or a host the desktop gate approved |
| Read the key from the keychain and call the gateway directly | The key's cloud caps hold; spend shows in the portal; the per-request cap bounds each call |
| Buy credits | Impossible from the app: purchases happen only on the payment processor's hosted page in the system browser, after the user signs in to the portal |
| Spend fast through many subagents | `CallGate` checks the worst case of every call; the gateway reserves before each call, so racing calls cannot overdraw ([2.5](#25-metering-and-usage-ledger)) |

## 2. Cloud side (Imperium-Cloud)

### 2.1 Shape: one service first, split later

The first release is one Rust binary, `imperium-cloud`, with these modules as crates in one
workspace, each owning its tables and talking to the others through Rust traits, never through
each other's tables:

```text
                  +----------------- imperium-cloud (one process) ------------------+
  app / CLI  ---> | gateway --> limits --> ledger (reserve/settle) --> adapters ---+-|--> providers
  (Imperium key)  |    |                     ^                                     | |
                  |    v                     |                                     | |
  browser   --->  | portal + accounts  --> billing (checkout, webhooks)            | |
                  | admin (own listener, own host)                                 | |
                  +--------------------------+-------------------------------------+ |
                                             v                                       |
                                     Postgres (one DB, schema per module)     key vault (KMS)
```

The split order, when measurement calls for it: the **gateway** (stateless, the hot path) first,
calling the ledger over an internal gRPC or HTTP API with the same reserve/settle contract; then
**billing** (webhooks, isolated from inference traffic); the admin console last.

### 2.2 Recommended stack and hosting

| Concern | Recommendation | Why | Alternatives and tradeoffs |
| --- | --- | --- | --- |
| Language | Rust, `tokio`, `axum`/`hyper`, `reqwest`, `sqlx` | Same language as the app; SSE and Chat Completions types are shared; low per-stream overhead | TypeScript or Go: faster to start, first-class Stripe SDKs, but a second toolchain and no shared types |
| Database | Postgres (managed), one database, a schema per module | Serializable transactions for the ledger; one backup story | A separate ledger store (for example TigerBeetle): stronger accounting primitives, one more system to run; revisit at scale |
| Cache and rate limits | In-process first; Redis (managed) when there is more than one gateway instance | No extra system in the first slice | Postgres-backed limits: simple, but adds load to the hot path |
| Secrets | A cloud KMS for envelope encryption of provider keys; the platform's secret store for service config | Provider keys never stored in plain text | Vault: more control, more to run |
| Hosting | A managed container platform with managed Postgres in one region, private networking, and a fixed egress IP option | Least operations for one person; portable images | A hyperscaler (AWS ECS with RDS and KMS): most control and compliance tooling, more setup; a rented VPS: cheapest, but patching, backups and TLS are ours |
| Region | The EU, if the operating entity and most users are there ([O5](#o5-hosting-provider-and-region)) | Privacy expectations and GDPR data residency | US: closer to most providers, lower latency to them |
| Payments | Stripe Checkout (hosted page) for credit packs | No card data touches our services | See [O3](#o3-payment-processor-and-merchant-of-record) |
| Identity | A hosted identity provider with passkeys and EU residency, or our own passkey auth | Less auth code to own | See [O6](#o6-identity-for-the-portal) |

Cost figures are not given: each depends on the platform and traffic, and they are estimates
until the first month of staging bills is in. Stage K0 records them.

### 2.3 OpenAI-compatible API gateway

- **Responsibility.** Authenticate the key, apply limits, reserve the worst-case cost, pick a
  provider route, translate and relay the request, read the provider's usage, settle the charge,
  and return a Chat Completions response or stream.
- **Interfaces.** `POST /v1/chat/completions` (streaming SSE and non-streaming; `tools`,
  `tool_choice`, parallel tool calls; `response_format`; `reasoning: {effort}` and
  `reasoning_effort`; `stream_options.include_usage`), `GET /v1/models`, the account routes of
  [1.1](#11-the-imperium-endpoint-kind), and `GET /healthz`. A Responses API and embeddings are
  later candidates, not in the first release.
- **Caching passthrough.** Provider prompt caching is passed through: OpenAI-style automatic
  caching needs nothing, and Anthropic's `cache_control` markers on content blocks are accepted in
  the request and passed to the native adapter. Cached input tokens reported by the provider are
  charged at the cached rate and reported in `usage.prompt_tokens_details.cached_tokens`. The
  gateway keeps a stable route per conversation (a hash of the key and the first message) so
  that caches on the provider side are hit.
- **Reasoning controls.** `low`, `medium`, `high` and `max` map per provider: OpenAI's
  `reasoning_effort` (`max` sent as `high`), Anthropic's thinking budget, and nothing for
  providers with no control, as the app does today. Reasoning tokens are billed as output tokens
  unless the provider prices them apart.
- **Data stores.** None of its own on the hot path, apart from an in-memory cache of key hashes
  and limits (30-second time to live, flushed on revocation through Postgres `LISTEN/NOTIFY`).
- **Failure modes.** A provider timeout or `5xx` before the first byte: next route if allowed,
  else `502`. A failure mid-stream: an error event, then settle on the tokens streamed so far
  (from the provider's usage when it sent one, else counted by the gateway's tokenizer
  estimate, recorded as estimated). The client disconnects: the upstream request is cancelled and
  settled the same way. The ledger is unreachable: refuse new requests (`503`), never serve
  unmetered. The gateway crashes mid-request: the reservation expires and the sweeper settles it
  at the reserved amount, flagged for review, so a crash never makes a free call;
  an admin adjustment refunds it if the provider's usage shows less.

### 2.4 Provider adapters and the provider-key vault

- **Adapters.** A trait `Adapter { prepare(request, route) -> UpstreamRequest; stream(...) ->
  Events; usage(...) -> Usage; map_error(...) }`. One generic OpenAI-compatible adapter covers most
  providers; native adapters where the compatible endpoint drops features (Anthropic Messages for
  `cache_control` and thinking). Each route in the price book names its adapter, its base URL
  and its data policy.
- **Upstream URLs are static.** Base URLs come from the deployed route table only; nothing in a
  request can name a host. See SSRF in [5.1](#51-threat-model).
- **Vault.** Provider keys are stored encrypted with a KMS data key (envelope encryption),
  decrypted only in the gateway process memory, never logged, never returned by any API, the admin
  console included (it shows the last four characters and the rotation date). Each provider key
  also has the provider-side spend limit or alert the provider offers, set by the operator, as a
  second fuse if one leaks. Rotation is an admin action that adds the new key, shifts traffic,
  then retires the old one.
- **Failure modes.** A provider revokes or rate-limits our key: the route is marked unhealthy and
  others serve; an alert fires. A KMS outage: keys already decrypted in memory keep working until
  restart; new instances cannot start, and the deployment pauses roll-outs.

### 2.5 Metering and usage ledger

- **Responsibility.** Hold every account's balance as the sum of an append-only ledger; reserve
  before a call, settle after, and never let a balance go below zero.
- **Data model (Postgres).**
  - `accounts(id, status, balance_micro_usd, reserved_micro_usd, version)`: a cached balance
    row, always equal to the sum of the account's entries, checked by an invariant job.
  - `ledger_entries(id, account_id, kind, amount_micro_usd, idempotency_key UNIQUE, request_id,
    price_version, created_at)`, kinds `purchase`, `usage`, `refund`, `dispute_hold`,
    `dispute_release`, `adjustment`, `promo`. Never updated or deleted.
  - `reservations(request_id PRIMARY KEY, account_id, key_id, amount_micro_usd, expires_at,
    state)`.
  - `usage_records(request_id, key_id, model, route, prompt_tokens, cached_tokens,
    completion_tokens, reasoning_tokens, provider_cost_micro_usd, charged_micro_usd, estimated,
    started_at, latency_ms, status)`: metadata only, no content.
- **Reserve.** One statement: `UPDATE accounts SET reserved = reserved + $hold WHERE id = $a AND
  balance - reserved >= $hold` plus the key's and the account's cap windows checked in the same
  transaction; zero rows updated means `402`. The hold is the worst case: prompt tokens (counted)
  times the input price plus `max_tokens` (capped by the model's `max_output`) times the output
  price. A request without `max_tokens` gets the model's default output cap for the hold.
- **Settle.** In one transaction: insert the `usage` entry keyed by `request_id` (a duplicate
  settle is a no-op through the unique key), lower `balance`, release the hold. Charge =
  provider cost from the provider's reported usage times the route's price version, plus the
  margin ([O4](#o4-pricing-margin)).
- **Idempotency.** The app's `Imperium-Request-Id` (or a client's `Idempotency-Key`) makes a
  retried request with the same id return the first result's status instead of running again,
  within 24 hours.
- **Reconciliation.** A daily job compares our provider costs with each provider's usage
  export or invoice and alerts on drift over 1%; a monthly report gives charged, provider cost
  and margin.
- **Failure modes.** A double settle: the unique key absorbs it. A lost settle (crash): the
  sweeper settles expired holds as described in [2.3](#23-openai-compatible-api-gateway). A
  balance row out of step with the entries: the invariant job pages and freezes new reservations
  for that account until fixed.

### 2.6 Accounts and auth

- **Responsibility.** Users, sign-in to the portal, API and device keys, device sign-in, and
  per-key limits.
- **Interfaces.** The portal (`https://<portal host>`): sign-up, sign-in, keys, limits, data
  policy, balance, top-up, receipts, account deletion and data export. The OAuth device routes of
  [1.1](#11-the-imperium-endpoint-kind). An internal `authenticate(key) -> KeyContext` used by
  the gateway.
- **Keys.** Shown once on creation; stored as an HMAC-SHA-256 of the key under a server pepper
  held in the secret store, never in plain text, with the prefix and last four characters kept
  for display. Scopes: `inference` and `read_account`. No key scope can change limits, data
  policy, payment or other keys; those need a portal session with a fresh re-authentication
  (passkey). Device keys carry the device name, the creating session and a last-used time.
- **Device flow.** Codes per RFC 8628: user code 8 characters from an unambiguous alphabet,
  10-minute expiry, polling interval 5 seconds with `slow_down`, the approval page showing the
  device name and the requesting IP's rough location so the user can spot a phishing attempt.
- **Data stores.** `users`, `credentials` (or the identity provider's ids), `api_keys`,
  `device_codes`, `portal_sessions`.
- **Failure modes.** The identity provider is down: portal sign-in fails, existing keys keep
  working. A stolen portal session: limits changes and new keys need re-authentication, and every
  such change sends an email.

### 2.7 Billing and payments

- **Responsibility.** Turn money into ledger credit and back, through a hosted checkout, so that
  no card data ever touches our services (Stripe Checkout keeps us at the lightest PCI scope,
  since the card form is Stripe's page).
- **Flow.** The portal creates a Checkout Session in `payment` mode for a credit pack or a custom
  amount (within a minimum and a maximum), with the account id in its metadata and an
  idempotency key. The browser goes to Stripe's page. Credit is granted **only** from the
  verified `checkout.session.completed` webhook (with `payment_status = paid`), never from the
  redirect back to the portal. Asynchronous methods (bank debits) credit on
  `checkout.session.async_payment_succeeded`.
- **Webhooks.** The raw body is verified against the `Stripe-Signature` header (HMAC-SHA-256 `v1`
  scheme, the library's 5-minute timestamp tolerance, constant-time compare; never a tolerance of
  0; other schemes ignored), events are de-duplicated by event id (Stripe may deliver one event
  more than once and in any order), queued, and acknowledged with `2xx` quickly ([S9](#sources)).
  The ledger entry's idempotency key is the Checkout Session id, so a duplicate event or a
  replayed one cannot credit twice.
- **Refunds and disputes.** A refund of unused credit is an admin action that debits the ledger
  first and then calls the refund API. `charge.dispute.created` puts a `dispute_hold` on the
  amount and freezes the account's keys if the balance cannot cover it; a won dispute releases it.
- **Auto top-up** (saved card, charged off-session when the balance falls low) is not in the
  first release ([O12](#o12-auto-top-up)).
- **Data stores.** `checkout_sessions`, `stripe_events(id UNIQUE, type, received_at, processed_at)`,
  and the ledger.
- **Failure modes.** Webhooks delayed: credit arrives late; the portal shows "payment received,
  crediting" from the session status. Webhook endpoint down: Stripe retries for up to three days
  in live mode, and an hourly job lists recent completed sessions and credits any missed.

### 2.8 Rate limiting and abuse controls

- Token buckets per key and per account: requests per minute, tokens per minute, concurrent
  streams. New accounts start with low limits that rise with account age and with paid top-ups
  that have cleared.
- A minimum top-up, a cap on top-ups per day for new accounts, and the processor's fraud
  screening (Stripe Radar) against card testing. Free credit, if any, only after a verified email
  and a device check, and never cashable.
- Region rules: requests from regions a provider does not serve are routed elsewhere or refused
  (for example the Gemini API terms limit where API clients may be offered, and to paid services
  only in the EEA, Switzerland and the UK, [S5](#sources)), and sanctioned regions are refused.
- Content: Imperium Cloud does not store or scan prompts. Provider safety systems apply as they
  do for any customer of theirs. A provider's abuse notice about traffic from our account is
  traced to a key through `request_id` (metadata only) and handled under the terms of service.
- **Failure modes.** A limit set too low for a legitimate burst: `429` with `Retry-After`, which
  the app already honours. A distributed attack on sign-up: the identity provider's bot
  protection and email verification.

### 2.9 Admin console

- A separate listener on its own host name, reachable only through the platform's private
  network or an allowlisted IP, with staff sign-in by passkey or hardware key only.
- Roles: `viewer` (accounts, ledger and usage metadata), `support` (freeze or unfreeze keys,
  small adjustments), `operator` (price book, routes, provider keys, kill switches), `owner`.
  Adjustments above a threshold need a second approver, or a cooling-off delay when there is one
  operator.
- Kill switches per provider, per route, per model, and global (refuse all new requests).
- Every admin action is written to an append-only audit table and mirrored to the log store, and
  nobody (staff included) can switch the audit log off. There is no content to show, and the
  console has no way to fetch any.

### 2.10 Observability

- Metrics (OpenTelemetry, Prometheus format): request rate, time to first byte, added latency
  (gateway time minus upstream time), errors by route, reservation backlog, webhook lag, ledger
  invariant status, margin by model.
- Structured logs carry `request_id`, account and key ids, model, route, token counts, status and
  timings. They never carry message content, tool arguments, tool results or headers holding
  secrets. A logging layer drops any field not on an allowlist, and a CI test fails if a request
  body reaches a log sink.
- Traces are sampled, with spans for auth, reserve, upstream and settle, and no bodies.
- Alerts: invariant drift, settle failures, reservation backlog, webhook lag over 10 minutes,
  provider error rate, provider cost drift, spend spikes per account (possible stolen key; the
  account is emailed).
- Log retention: 30 days for request logs, then deleted; financial records as the law requires
  ([3.2](#32-retention)).

## 3. Privacy and data handling

### 3.1 No prompt or response logging by default

Imperium Cloud stores no prompts, completions, tool calls, tool results, images or files, by
default and in the first release with no way to turn it on. It stores request metadata (time,
key, model, route, token counts, cost, status, latency, IP for abuse controls). This is the same
default OpenRouter documents: metadata only, with content logging an opt-in ([S1](#sources)).
Imperium Cloud does not offer the opt-in at all.

### 3.2 Retention

| Data | Kept | Why |
| --- | --- | --- |
| Request logs (metadata) | 30 days | Debugging, abuse |
| Usage records (metadata) | Account lifetime, then 90 days | The user's usage history and disputes |
| Ledger and payment records | As tax and accounting law requires (often 6 to 10 years; depends on [O2](#o2-legal-entity-and-jurisdiction)) | Legal obligation |
| IP addresses | 30 days in logs; a coarse location kept with device keys | Abuse, phishing defence on device sign-in |
| Content | Never stored | |

Account deletion removes the profile, keys and usage records after the open balance is refunded
or forfeited per the terms, keeping only the ledger and payment records the law requires,
pseudonymised.

### 3.3 Provider data policies passed through

The price book records for every route what the provider says it does with API data: whether it
trains on it, how long it retains it (for abuse monitoring, typically), whether a zero-retention
arrangement applies to our account, and where it processes. For example, Google's Gemini API
uses content to improve its products on unpaid services, and on paid services does not, while
still logging prompts for a limited time for abuse detection ([S5](#sources)); Imperium Cloud only
ever uses paid tiers.

Each request carries a **data policy** (`Imperium-Data-Policy` header, or the account default):

- `no_training` (the default): only routes whose provider does not train on API data. This
  mirrors OpenRouter's `data_collection: "deny"` ([S2](#sources)).
- `zdr`: only routes covered by a zero-data-retention arrangement between Imperium Cloud and the
  provider (see [3.4](#34-zero-data-retention-option)).
- `standard`: any route in the catalogue, training included, never chosen silently: the user picks
  it in the portal and the app shows it.

A request whose model has no route under its policy gets `451` and is never retried with a
weaker policy. The catalogue shows, per model, which policies it can serve.

### 3.4 Zero-data-retention option

ZDR is a per-account or per-request setting that routes only to providers with which Imperium
Cloud has a ZDR agreement on its account (most providers grant it per customer on request, so
each route's ZDR status is a fact the operator records with evidence, not an assumption). It
narrows the catalogue; the picker greys out models with no ZDR route. OpenRouter's definition is
the model: no routine storage of prompts or responses after processing, with narrow legal
exceptions ([S1](#sources)). Whether ZDR is the default is [O8](#o8-default-data-policy).

### 3.5 Disclosure in the app

Before the first sign-in, and in Settings, Imperium Cloud, the app says plainly:

- Imperium Cloud is optional. Local models stay the default and never use it.
- When you pick an `imperium:` model, everything in that conversation's context (your messages,
  files and tool output the agent read, images) is sent to Imperium Cloud and to the provider
  that serves the model. The route's provider is shown on the model's row.
- Imperium Cloud does not store the content. It stores usage metadata and payment records, for
  the times in the retention table, with a link to the privacy policy.
- What the provider does with it, per the data policy you chose.
- Spending is limited by your caps, which only you can raise, in the portal.

The session header shows a cloud badge with the provider name while an `imperium:` model is in
use, the same way it marks other hosted models.

## 4. Business and legal prerequisites (open)

These are the user's decisions. None is decided here. Each blocks the paid launch
([stage K8](#stage-k8-launch-gate)) but not the client work or a private alpha with no money
taken. Nothing here is legal advice; each item needs the user's own reading and, for the
contracts and tax, a professional.

### 4.1 Provider terms on resale and aggregation

| Provider | What the terms say (read 2026-11-29) | Status |
| --- | --- | --- |
| Anthropic | Commercial Terms §D.4 bars using the Services to build a competing product and reselling them "except as expressly approved by Anthropic"; §A.1 allows powering products the customer offers its own end users. Effective 2025-06-17 ([S4](#sources)) | Verified page; a gateway that resells API access needs Anthropic's written approval or a partner channel |
| OpenAI | Services Agreement: the customer may not resell or lease access to its account or an end-user account; building customer applications for end users is allowed; reseller channels are contemplated ([S6](#sources)) | Seen through search snippets of several versions, not the governing text; unverified |
| Google (Gemini API) | Terms effective 2026-03-23: no general resale clause found; API clients only in available regions, and only paid services in the EEA, Switzerland and the UK; no competing models; Grounding results may not be resold ([S5](#sources)). An older (2024) version barred powering another API (unverified for the current text) | Partly verified; ask Google, or source through a cloud partner programme |
| DeepSeek | Open Platform terms (one hosted copy) bar reselling or leasing access to an account or end-user account; newer versions not checked ([S7](#sources)) | Unverified for the current version |
| Mistral | Commercial and general terms bar buying, selling or transferring API keys or accounts with third parties; partner resale needs Mistral's approval ([S10](#sources)) | Unverified; full text not read |
| OpenRouter (as an upstream) | Terms §7 item 4 forbids reselling API access to models or building a competing service; credits are non-transferable (§4.4). Updated 2026-08-31 ([S3](#sources)) | Verified; rules OpenRouter out as Imperium Cloud's upstream |
| Hyperscaler marketplaces (Bedrock, Vertex AI, Azure) and open-weight inference hosts | Not researched here | Unverified; each may have a reseller or ISV programme |

The pattern: most first-party providers allow building an application on their API but not
reselling raw access without approval. An OpenAI-compatible gateway with one key is, legally,
much closer to reselling access than to an application. So the sourcing route is the first
decision ([O1](#o1-upstream-sourcing)).

### 4.2 Payment processor and merchant setup

The processor account, the legal entity it belongs to, the business type it is registered for
(some processors treat AI API resale as a restricted or higher-risk category; unverified for
Stripe), payouts, and statement descriptor. See [O3](#o3-payment-processor-and-merchant-of-record).

### 4.3 Tax and VAT

For electronically supplied services to consumers in the EU, VAT is due where the customer is,
and the One Stop Shop lets a supplier register once instead of in every member state; a supplier
needs two non-contradictory pieces of evidence of the customer's location ([S11](#sources)). The
UK, US states and other countries have their own rules. Prepaid credit may be taxed at purchase
or at use depending on the jurisdiction and whether credits are single-purpose vouchers
(unverified). A merchant of record takes this liability on: Stripe Managed Payments is Stripe as
merchant of record for digital products, handling indirect tax in its supported markets, while
Stripe Tax alone leaves the liability with us ([S13](#sources)).

### 4.4 Terms of service and privacy policy

Needed before launch: terms of service (acceptable use flowed down from every provider's
policies, credit terms, refunds, expiry, suspension, liability), a privacy policy matching
[section 3](#3-privacy-and-data-handling), a data processing addendum for business customers, a
sub-processor list (each provider, the host, the processor, the identity provider), and a
cookie notice for the portal (essential cookies only).

### 4.5 Fraud, KYC and chargebacks

Prepaid credit spent on inference is a target for stolen cards (the inference is consumed before
the chargeback arrives). Decisions: minimum and maximum top-ups, limits for new accounts, when to
ask for identity verification (above a lifetime top-up amount, for business invoicing),
chargeback handling ([2.7](#27-billing-and-payments)), and whether prepaid-only is kept (the
plan's assumption, which limits exposure to the balance). See [O14](#o14-kyc-thresholds).

### 4.6 Pricing margin

How Imperium Cloud earns: a fee on each top-up (OpenRouter charges 5.5% with a $0.80 minimum on
card purchases, 5% on crypto, and passes inference prices through with no markup, [S1](#sources)),
a markup per token, or both. See [O4](#o4-pricing-margin).

## 5. Security

### 5.1 Threat model

Assets: account balances and payment flows; the provider keys; users' Imperium keys; users'
prompts in transit; the ledger's integrity. Trust boundaries: the user's machine (where agents
run as the user), the public internet, the gateway, the processor's webhooks, the providers.

| Threat | Attack path | Controls | Acceptance check |
| --- | --- | --- | --- |
| T1. Stolen Imperium key | Read from the keychain by malware or an agent, pasted into a transcript or a public repository | Per-key cloud caps (daily, monthly, per request, concurrency); redaction of `imk_` in transcripts, logs and exports; revoke in one click; spend-spike alert by email; key prefix for secret scanning | Redaction test feeds a key through a tool result, an error and an export and finds it nowhere (C3); a key at its cap gets `402` (K1) |
| T2. A prompt-injected agent tries to spend | A web page or file tells the agent to sign in, raise caps, buy credits, or loop on an expensive model | No agent tool for billing; gates on the RPCs; floor and `user_only` on the CLI; local caps checked by `CallGate` on every call; per-session cap; cloud caps the key cannot change; purchases only on the hosted page | Gate tests: an agent's command, a mod frame, a phone and a token holder each get `-32005` for every write method; a loop test stops at the session cap (C3, C5) |
| T3. A provider key leaks | A bug logs it, the admin console shows it, a dependency exfiltrates it | KMS envelope encryption; decrypted only in gateway memory; allowlisted logging; never returned by any API; provider-side spend limits; rotation runbook; dependency review (`cargo-deny`) | A test greps all log output of the integration suite for every configured provider key; rotation drill in staging (K6) |
| T4. Ledger race | Many parallel requests on one key each pass a balance check that only counts settled spend | Reserve the worst case atomically before every call; caps in the same transaction; settle by unique `request_id` | 1,000 concurrent requests against a balance that covers 10 never overdraw, and the balance equals the sum of entries afterwards (K1) |
| T5. Webhook forgery or replay | A forged `checkout.session.completed`, or a captured one replayed | Signature check on the raw body, `v1` only, 5-minute tolerance; event id de-duplication; credit keyed by Checkout Session id; fetch the session from the API before crediting | A forged event, a replay of a valid one and a stale one each credit nothing (K3) |
| T6. SSRF through the gateway | A request names an upstream host, or an `image_url` points at an internal address the gateway fetches | Upstream hosts only from the deployed route table; the gateway never fetches user URLs: `image_url` is passed to the provider unchanged or refused, and `data:` URLs are size-capped; if fetching is ever needed, it goes through an egress proxy that refuses private, link-local and metadata ranges | A request with `image_url` set to a link-local metadata address and to `localhost` makes no connection from the gateway (K1) |
| T7. Account takeover in the portal | Phished password, stolen session | Passkeys; re-authentication for limits, keys, data policy and payouts; email on every such change | Raising a limit with a session older than 5 minutes asks for re-authentication (K2) |
| T8. Device-code phishing | An attacker starts a device flow and gets the user to approve it | The approval page shows the device name, the request's rough location and a warning; codes expire in 10 minutes; new device keys start with low caps until the user confirms them | Approval page test; a new device key's default caps (K2) |
| T9. Malicious base URL on the client | An agent edits `[endpoints.imperium].base_url` to an attacker host to capture the key | The client sends the Imperium key only to the built-in host or a host approved through the desktop gate, and refuses otherwise | A changed `base_url` makes no call and sends no key (C2) |
| T10. Admin abuse or compromise | A staff account or the admin listener is compromised | Separate listener and host, private network, passkeys, roles, two-person rule or delay for credits, append-only audit | Admin routes unreachable on the public listener (K5) |
| T11. Cost-estimation abuse | A request with huge `max_tokens`, or provider usage under-reported | Hold uses `max_output` caps; the gateway counts streamed tokens and settles on the larger of its count and the provider's when they differ beyond a margin, flagged | A stream with usage omitted is settled on the gateway count (K1) |

### 5.2 Further controls

- TLS everywhere; HSTS on the portal; the app pins nothing (certificate rotation by the host
  would break it) but refuses plain HTTP for an `imperium` endpoint.
- Dependencies: `cargo-deny` advisories and licences in the cloud repository's CI, as here.
- Secrets in the cloud repository's CI only as environment-scoped secrets; no long-lived cloud
  credentials (OIDC to the host where it supports it).
- An external penetration test or an independent security review before [K8](#stage-k8-launch-gate).
- A security contact and disclosure policy published with the portal.

## 6. Stages

Each stage is one pull request in its repository, against `experimental` here and against the
default branch of the cloud repository. Client stages run against the fake gateway (stage C1),
so they do not wait for the cloud. Statuses are all `pending`.

### Stage C1: cloud API types and a fake gateway

- Objective: the wire types of [1.1](#11-the-imperium-endpoint-kind) as a crate, and a fake
  gateway that implements them for tests, like `imperium-github-fake`.
- Depends on: none.
- Owned paths: `crates/imperium-cloud-api/` (new), `crates/imperium-cloud-fake/` (new),
  `Cargo.toml` (workspace members).
- Acceptance checks: the fake serves `/v1/chat/completions` (streaming with a final usage chunk
  carrying `cost_micro_usd`, tool calls, an injected mid-stream failure), `/v1/models`, the
  account routes, the device flow (approve, deny, expire, `slow_down`) and scripted `401`, `402`,
  `429` and `451`; it records every request so tests can assert headers and bodies;
  `cargo test -p imperium-cloud-fake` passes in CI.
- Status: pending. Outcome: none.
- Handoff notes: keep `imperium-cloud-api` free of app dependencies so the private repository can
  depend on it by git revision ([O10](#o10-repository-shared-types-and-names)).

### Stage C2: the `imperium` endpoint kind

- Objective: model calls to `imperium:<model>` through the existing client, with effort mapping,
  request ids, error mapping, gateway-charged cost into usage and budgets, and the base-URL lock.
- Depends on: C1.
- Owned paths: `crates/imperium-config/src/settings.rs`, `crates/imperium-config/src/endpoints.rs`,
  `crates/imperium-models/src/`, `crates/imperium-core/src/openai/`,
  `crates/imperium-core/src/budgets.rs`, tests beside them.
- Acceptance checks: a session on `imperium:test/model` against the fake streams text and runs a
  tool; `reasoning.effort` is sent with `max` intact; a retry reuses `Imperium-Request-Id`; `402`
  stops the turn with a budget message and triggers no escalation; the usage record holds the
  fake's charged cost; a changed `base_url` sends no key (T9); with no `imperium` endpoint, a
  full session makes no connection to the fake's host (G1); CI green.
- Status: pending. Outcome: none.

### Stage C3: sign-in, key handling and gates

- Objective: device sign-in, keychain storage, sign-out with revocation, the `cloud.*` protocol
  methods with their gates, the floor additions, and `imk_` redaction.
- Depends on: C2.
- Owned paths: `crates/imperium-core/src/cloud/` (new), `crates/imperium-core/src/rpc/`,
  `crates/imperium-protocol/` (a protocol minor bump, recorded in
  [02](../02-architecture.md)), `crates/imperium-policy/src/permissions.rs`,
  `crates/imperium-cli/src/` (`imperium cloud login|logout|status|usage`).
- Acceptance checks: sign-in against the fake stores the key under `imperium.cloud` in
  `MemorySecrets` and writes only the reference to `config.toml`; an agent's command, a mod
  frame, a paired phone and a token holder get `-32005` on every write method; the CLI commands
  hit the floor and the request is `user_only`; a key passed through a tool result, an error, a
  log line and a session export appears nowhere unmasked (G3, T1); sign-out calls revoke, then
  deletes the secret; CI green.
- Status: pending. Outcome: none.

### Stage C4: catalogue and model picker

- Objective: fetch and cache the catalogue; the desktop picker adds chosen models to the model
  table with tier, tags and context window; data policy per model shown.
- Depends on: C3.
- Owned paths: `crates/imperium-core/src/cloud/`, `apps/desktop/src/` (the Models panel and the
  new picker), generated protocol types.
- Acceptance checks: no catalogue row is routable until the user adds it (a routing unit test
  with a fresh catalogue and `prefer = "cloud"` never picks an un-added model); the picker writes
  a valid `[[models.catalog]]` row; the catalogue is fetched only while signed in; web tests
  green in CI.
- Status: pending. Outcome: none.

### Stage C5: usage, balance and local hard caps

- Objective: the Settings panel, the Usage panel's charged costs and reconciliation notice, the
  low-balance alert, and local caps in `<data>/cloud/limits.json` checked by `CallGate`.
- Depends on: C3 (C4 for the panel's model names).
- Owned paths: `crates/imperium-core/src/cloud/`, `crates/imperium-core/src/budgets.rs`,
  `apps/desktop/src/` (Settings, Imperium Cloud; Usage).
- Acceptance checks: a session at its local session cap is stopped before the next call, and 20
  parallel subagents cannot pass a daily cap by more than one call's worst case (G5); lowering a
  cap works from any local caller but the phone, raising works only through the gate (G4); a
  tampered `limits.json` blocks cloud calls; the panel shows the fake's balance; CI green.
- Status: pending. Outcome: none.

### Stage C6: opt-in experience, disclosure and docs

- Objective: the disclosure dialog and text of [3.5](#35-disclosure-in-the-app), the cloud badge,
  and the docs: [04](../04-models-and-routing.md) (the kind, the effort row), [05](../05-tools-and-isolation.md)
  (the floor additions), [07](../07-desktop-ui.md) (the panels), [10](../10-configuration.md)
  (the endpoint and secret).
- Depends on: C5.
- Owned paths: `apps/desktop/src/`, `docs/04-models-and-routing.md`, `docs/05-tools-and-isolation.md`,
  `docs/07-desktop-ui.md`, `docs/10-configuration.md`, this plan.
- Acceptance checks: the disclosure shows before the first sign-in and cannot be skipped; a CI
  check fails if any default config or onboarding path names an Imperium Cloud host outside the
  `cloud` module (G1); docs checks green.
- Status: pending. Outcome: none.

### Stage C7: staging smoke test

- Objective: an opt-in CI workflow, like `github-live.yml`, that runs the C2 scenario against the
  cloud's staging deployment with a test key held as an environment secret.
- Depends on: C6 and K3.
- Owned paths: `.github/workflows/cloud-live.yml` (new), `crates/imperium-cli/tests/`.
- Acceptance checks: streaming, a tool call, a `402` from a test key with a tiny cap, and usage
  agreeing with the staging ledger within 1%; the workflow never runs on pull requests from
  forks.
- Status: pending. Outcome: none.

### Stage K0: repository and environments (user-owned start)

- Objective: the private repository, its CI (fmt, clippy, tests, `cargo-deny`, a Postgres
  service container), staging and production projects on the chosen host, and a recorded cost
  baseline.
- Depends on: the user creating the repository and the hosting account ([O5](#o5-hosting-provider-and-region),
  [O10](#o10-repository-shared-types-and-names)).
- Owned paths (cloud repository): `/` (workspace), `.github/workflows/`, `deploy/`.
- Acceptance checks: CI green on an empty workspace; a staging deploy serves `/healthz`; no
  production deploy exists.
- Status: pending. Outcome: none.

### Stage K1: gateway and ledger (the first slice)

- Objective: one service with accounts and keys (admin-created, no portal yet), the gateway with
  the generic OpenAI-compatible adapter on one route, reservations and settlement, rate limits in
  process, and allowlisted logging. Credits are granted by an admin command only: no payments.
- Depends on: K0, C1 (the types).
- Owned paths: `crates/gateway/`, `crates/ledger/`, `crates/accounts/`, `crates/adapters/`,
  `crates/server/` (the binary), `migrations/`.
- Acceptance checks: the C1 contract tests pass against this service as well as the fake; the
  ledger race test of T4; the SSRF test of T6; the estimate test of T11; a key at its cap gets
  `402`; a CI test proves no request body reaches a log sink (G6); the balance-equals-entries
  invariant holds after the whole suite.
- Status: pending. Outcome: none.
- Handoff notes: this slice is usable as a **private alpha** by the user alone, with the user's
  own provider key on the route, which is not resale. It needs none of section 4.

### Stage K2: portal and device sign-in

- Objective: the portal (sign-up, sign-in, keys, limits with re-authentication, data policy,
  usage), the identity integration ([O6](#o6-identity-for-the-portal)), and the device flow.
- Depends on: K1.
- Owned paths: `crates/accounts/`, `crates/portal/`, `migrations/`.
- Acceptance checks: the app's C3 sign-in works against staging; T7 and T8 checks; key
  revocation takes effect at the gateway within 30 seconds.
- Status: pending. Outcome: none.

### Stage K3: prepaid credits and webhooks (test mode)

- Objective: Checkout in `payment` mode, webhook verification and de-duplication, crediting,
  refunds and disputes, the missed-webhook job; processor in test mode only.
- Depends on: K2 and [O3](#o3-payment-processor-and-merchant-of-record).
- Owned paths: `crates/billing/`, `migrations/`.
- Acceptance checks: T5 checks; a test card purchase credits once even with the event delivered
  three times; a dispute event holds the amount and freezes keys when uncovered; no card field
  exists in any of our forms or tables.
- Status: pending. Outcome: none.

### Stage K4: abuse controls

- Objective: per-key and per-account buckets, new-account limits, top-up limits, region rules,
  and the shared limit store when there is more than one instance.
- Depends on: K3.
- Owned paths: `crates/limits/`, `crates/gateway/`.
- Acceptance checks: limits hold across two gateway instances; a new account cannot exceed its
  starting limits; a request from a refused region gets `451`.
- Status: pending. Outcome: none.

### Stage K5: admin console

- Objective: the console of [2.9](#29-admin-console) on its own listener, with roles, kill
  switches, price book versions, provider key rotation and the audit log.
- Depends on: K3.
- Owned paths: `crates/admin/`, `migrations/`.
- Acceptance checks: admin routes are unreachable on the public listener (T10); every admin
  action writes an audit row; a provider key is never returned in any response; a kill switch
  stops new requests on its route within 30 seconds.
- Status: pending. Outcome: none.

### Stage K6: observability and reconciliation

- Objective: metrics, traces, alerts, the daily provider-cost reconciliation and the monthly
  margin report; the provider-key rotation drill.
- Depends on: K5.
- Owned paths: `crates/observability/`, `deploy/`, `docs/runbooks/`.
- Acceptance checks: T3 log grep; each alert fires in staging from an injected fault; a rotation
  drill completes with no failed requests.
- Status: pending. Outcome: none.

### Stage K7: more providers, caching and ZDR routing

- Objective: the Anthropic native adapter, cache passthrough and cached-token billing, multiple
  routes per model with pre-first-byte fallback, data-policy routing (`no_training`, `zdr`,
  `standard`).
- Depends on: K4, and the sourcing decision [O1](#o1-upstream-sourcing) for which providers.
- Owned paths: `crates/adapters/`, `crates/gateway/`, `crates/catalogue/`.
- Acceptance checks: `cache_control` reaches the provider and cached tokens are billed at the
  cached rate; a request under `zdr` never reaches a non-ZDR route and gets `451` when none
  exists; fallback never happens after the first byte.
- Status: pending. Outcome: none.

### Stage K8: launch gate

- Objective: switch on live payments and public sign-up.
- Depends on: K6, K7, C7, and every item of [section 4](#4-business-and-legal-prerequisites-open)
  settled by the user, with the provider terms re-read on the day.
- Owned paths: none in code; the launch checklist in the cloud repository's `docs/`.
- Acceptance checks: written approval or a partner agreement on file for each provider in the
  catalogue (or a recorded reading that its terms allow this use); terms, privacy policy and
  sub-processor list published; tax registration or a merchant of record in place; an external
  security review with no open high findings; backups restored once in a drill; the user's
  explicit go-ahead.
- Status: pending. Outcome: none.

### Stage K9: split the gateway out (when measured)

- Objective: run the gateway as its own deployable calling the ledger's internal API.
- Depends on: K8 and a [revisit trigger](#decision-record) being met.
- Owned paths: `crates/server/`, `crates/ledger/` (the internal API), `deploy/`.
- Acceptance checks: the C1 contract tests and the T4 race test pass with the split; added p95
  latency does not grow.
- Status: pending. Outcome: none.

### Smallest viable first slice

**C1 + C2 in this repository, and K0 + K1 in the cloud repository.** That gives a working
`imperium:` endpoint against the fake and against one real service with a correct, race-proof
ledger, credits granted by hand, and the user as the only customer on their own provider key. It
proves the hard parts (streaming relay, metering, reservations, no-content logging, the client
gates' foundations) without money, legal exposure or a portal, and every later stage adds to it
without rework.

## 7. Open decisions

### O1. Upstream sourcing

- Options: (a) direct accounts with each first-party provider, each with written resale approval
  or a partner agreement; (b) hyperscaler marketplaces (Bedrock, Vertex AI, Azure) under an ISV or
  reseller programme; (c) open-weight models only, on inference hosts whose terms allow resale;
  (d) a mix, starting with whatever is cleared first.
- Recommendation: (d). Start the private alpha on the user's own key (no resale), apply for
  approval with the providers the user most wants, and launch with only cleared routes.
  OpenRouter is ruled out as an upstream ([S3](#sources)).

### O2. Legal entity and jurisdiction

- Options: a sole trader; a limited company in the user's country; a company elsewhere for
  processor or tax reasons.
- Recommendation: a limited company in the user's own country, which limits personal liability
  for a service that holds customers' prepaid money. To confirm with an accountant.

### O3. Payment processor and merchant of record

- Options: (a) Stripe Payments with Checkout and Stripe Tax (we are the merchant and carry tax
  filing); (b) Stripe Managed Payments (Stripe as merchant of record for digital products; one
  regional page gives a 3.5% fee on top of processing, unverified; Connect not supported,
  [S13](#sources)); (c) another merchant of record (Paddle, Lemon Squeezy).
- Recommendation: (b) if Stripe accepts AI API credits as a supported product (to check with
  Stripe), else (c), so a one-person operation does not file VAT in many countries. (a) once
  volume justifies the tax work.

### O4. Pricing margin

- Options: (a) a fee on top-ups with provider prices passed through (the OpenRouter model: 5.5%,
  minimum $0.80, [S1](#sources)); (b) a per-token markup; (c) both.
- Recommendation: (a). It is transparent, the catalogue shows the provider's own prices, and the
  ledger stays simple. The percentage is the user's call; it must at least cover processing,
  merchant-of-record and tax costs, fraud losses and hosting.

### O5. Hosting provider and region

- Options: a managed container platform with managed Postgres; a hyperscaler; a rented server.
- Recommendation: a managed container platform in the EU (if the entity is in Europe) with
  managed Postgres, KMS and a fixed egress IP. Move to a hyperscaler when compliance or scale
  asks for it.

### O6. Identity for the portal

- Options: (a) a hosted identity provider with passkeys and EU data residency; (b) our own
  passkey and email-link auth.
- Recommendation: (a), to own less security-critical code, provided its data residency and
  sub-processor terms fit the privacy policy. (b) if no provider fits.

### O7. Desktop sign-in flow

- Options: (a) the device flow everywhere; (b) RFC 8252 loopback redirect with PKCE for the
  desktop and CLI on a desktop, the device flow for servers and headless use.
- Recommendation: (a) first (one code path, and the device-name display helps against phishing),
  (b) later for a smoother desktop sign-in.

### O8. Default data policy

- Options: `no_training` by default with `zdr` opt-in; `zdr` by default.
- Recommendation: `no_training` by default, `zdr` one switch away. ZDR by default would shrink the
  catalogue to the routes with agreements and could surprise users with `451`s.

### O9. Credit expiry and refunds

- Options: credits never expire; expire after 12 months of inactivity; unused credit refundable
  within a period.
- Recommendation: no expiry, and unused credit refundable on request within 30 days of purchase,
  unless the tax or legal advice says otherwise (expiry and voucher rules vary by country).

### O10. Repository, shared types and names

- Options: the wire types in this public repository (`crates/imperium-cloud-api`), consumed by
  the private repository by git revision; or duplicated in both.
- Recommendation: public shared crate. It holds no secrets, lets the fake and the real service
  pass the same contract tests, and documents the API openly. Repository name `Imperium-Cloud`
  (private) unless the user prefers another.

### O11. Server mode sign-in

- Options: refuse in server mode (first release); allow through the server's own admin CLI.
- Recommendation: refuse first (`-32010`, feature `cloud_sign_in`); revisit with the server
  package's later stages, since a shared server raises who-pays questions.

### O12. Auto top-up

- Options: not offered; offered, off by default, set only in the portal with a monthly maximum.
- Recommendation: not in the first release. Later, off by default, portal-only, with a monthly
  maximum, since it turns a stolen key into a charge on the user's card.

### O13. Default local caps

- Options: no defaults; small defaults the user raises.
- Recommendation: defaults of $1 per session, $5 per day and $25 per month in local caps, and a
  $25 monthly cap on each new device key in the cloud, all shown at sign-in and easy to change
  through the gate.

### O14. KYC thresholds

- Options: none (prepaid only, card checks by the processor); identity checks above a lifetime
  top-up amount; checks for business invoicing only.
- Recommendation: prepaid only, the processor's fraud screening, low limits for new accounts, and
  identity checks only above a lifetime top-up threshold the user sets (or the merchant of record
  requires).

### O15. Brand and domains

- Options: a subdomain of an existing Imperium domain (`api.` and `account.`) or a new domain.
- Recommendation: subdomains of the project's main domain, so the app's built-in host and the
  portal's name are obviously Imperium's, which helps against phishing.

## Sources

Read on 2026-11-29. Snippet-only sources are marked.

- S1. OpenRouter, FAQ (fees, no inference markup, logging, ZDR): <https://openrouter.ai/docs/faq>
- S2. OpenRouter, provider routing (`data_collection`, `zdr`, `allow_fallbacks`, `max_price`):
  <https://openrouter.ai/docs/features/provider-routing>
- S3. OpenRouter, Terms of Service, updated 2026-08-31 (§7 items 4 and 14, §4.4):
  <https://openrouter.ai/terms>
- S4. Anthropic, Commercial Terms of Service, effective 2025-06-17 (§A.1, §D.4):
  <https://www.anthropic.com/legal/commercial-terms>
- S5. Google, Gemini API Additional Terms of Service, effective 2026-03-23:
  <https://aistudio.google.com/docs/terms>; 2024 version (snippet only):
  <https://ai.google.dev/gemini-api/terms-archive/terms_05_02_24>
- S6. OpenAI, Services Agreement (snippets of several versions only):
  <https://openai.com/policies/services-agreement/>
- S7. DeepSeek, Open Platform Terms of Service (snippet only):
  <https://cdn.deepseek.com/policies/en-US/deepseek-open-platform-terms-of-service.html>
- S8. Stripe, billing credits (burndown at invoice creation; real-time in private preview):
  <https://docs.stripe.com/billing/subscriptions/usage-based/billing-credits>
- S9. Stripe, receive events in a webhook endpoint (signature, tolerance, duplicates, ordering,
  retries): <https://docs.stripe.com/webhooks>
- S10. Mistral AI, Commercial Terms of Service (snippet only):
  <https://legal.mistral.ai/terms/commercial-terms-of-service>
- S11. Irish Revenue, VAT and electronically supplied services (place of supply, OSS, location
  evidence): <https://www.revenue.ie/en/vat/vat-on-services/electronic-services/vat-and-electronically-supplied-services/index.aspx>
- S12. IETF, RFC 8628, OAuth 2.0 Device Authorization Grant: <https://www.rfc-editor.org/rfc/rfc8628>
- S13. Stripe, Managed Payments (merchant of record; snippet of docs and regional pages):
  <https://docs.stripe.com/payments/managed-payments>
