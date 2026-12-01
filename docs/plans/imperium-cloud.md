# Plan: Imperium Cloud, client side (one key and centralised billing)

Revision: 2026-11-29, revision 7, the owner's decision checklist answers (account currency and
its display, the relay trial, the minimum top-up and auto top-up default); revision 6 was
security audit round 1 (client side split out of revision 1; revised after critic rounds 1 to 3,
the in-app sign-up decision, the two account tiers, and the accepted findings of an independent
security audit).
Roadmap [item 71](../12-roadmap.md#next-in-order). Status: in progress (C1 and C2 merged; C3 pending merge).

The user decided (2026-11-29): "I think imperium would greatly benefit from the centralised
billing model and single-key usage. Plan for this to be consolidated." **Imperium Cloud** is an
opt-in hosted service. One Imperium key and one prepaid balance reach hosted models from many
providers through one OpenAI-compatible gateway, the way OpenRouter works.

This document plans the app side in this repository: the `imperium` endpoint kind, sign-in and key
handling, the catalogue, usage, balance and local caps, the disclosure, and the shared wire types
and fake gateway. The cloud services, privacy and retention, the threat model, the business and
legal prerequisites, the cloud stages (K0 to K9) and the open decisions (O1 to O15) live in the
cloud plan, [`docs/plans/imperium-cloud.md`](https://github.com/Densetsu152637/Imperium-Cloud/blob/main/docs/plans/imperium-cloud.md) in the private `Imperium-Cloud`
repository. Where the two disagree on the wire contract, stage C1's crate wins.

Imperium stays local-first. Princeps on `ncm-server`, llama.cpp and vLLM stay the defaults.
Nothing in this plan contacts Imperium Cloud until the user signs in, and local use never needs
it.

## Header

- **Goals** (each boolean, with how it is checked):
  - G1. With no `[endpoints.<name>]` of kind `imperium` and no sign-in, the daemon makes no
    connection to any Imperium Cloud host. The one exception is a revocation queued by a sign-out
    that happened offline ([1.2](#12-sign-in-and-key-handling)), which contacts only the revoke
    route. Checked by a test that points the built-in host constant at a recording fake and runs a
    full session (stage C2 builds the recorder) and by the CI grep in stage C6.
  - G2. A user who signs in can run a session on `imperium:<model>`, with streaming, tools and
    reasoning effort, using only the one Imperium key. Checked by the fake-gateway end-to-end
    test (stages C2 and C3), then the staging smoke test (stage C7).
  - G3. The Imperium key never appears in `config.toml`, a transcript, a log, an event or an
    error. Checked by the redaction tests of stage C3.
  - G4. Nothing on the user's machine, an agent included, can raise a **cloud** cap, buy credits,
    start a subscription, mint or create keys or widen the data policy: those need a passkey
    assertion with user verification, bound to that one action (cloud plan 2.6, stages K1 to
    K3); a provider (Google) session alone is never
    enough. The **local** gates stop the plain case: an agent's shell command, a
    mod frame, a paired phone and a token holder get `-32005` or the floor's `user_only` ask for
    sign-in, sign-out, raising a local cap and top-up. They are not a boundary against an agent
    that deliberately evades them (the user-process check in `crates/imperium-core/src/peer.rs`
    says so; an agent can read the keychain); the cloud caps are the boundary. Checked by the gate
    tests of stages C3 and C5.
  - G5 (client half). Local caps stop paid calls before the cloud has to, even with many
    subagents racing, overrunning by at most one call's worst case. Checked by the client cap
    tests of stage C5; the cloud half is the cloud plan's ledger test.
- **Scope:** the `imperium` endpoint kind, sign-in, key handling, catalogue, usage, balance, caps
  and disclosure in the app; the shared wire-type crate and the fake gateway.
- **Non-goals:** everything the cloud runs; making Imperium Cloud a default or a requirement;
  syncing sessions, memory or files through the cloud (that is [19](../19-sharing-and-sync.md));
  hosted web search; a mobile purchase flow.
- **Assumptions:** client stages run against the fake gateway (C1) and do not wait for the cloud,
  except C7.
- **Relevant paths:** `crates/imperium-config/src/settings.rs`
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
2. [Stages](#2-stages)
3. Cloud side, privacy, security, business prerequisites, open decisions: the
   [cloud plan](https://github.com/Densetsu152637/Imperium-Cloud/blob/main/docs/plans/imperium-cloud.md) (private)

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
  `Imperium-Request-Id` (a ULID the daemon makes per call; the gateway scopes it per key and
  answers a reused id with `409` while in flight or after a charged result, so a call is never
  run or charged twice) and `Imperium-Data-Policy` (see
  [section 3](https://github.com/Densetsu152637/Imperium-Cloud/blob/main/docs/plans/imperium-cloud.md#3-privacy-and-data-handling)),
  which may only narrow the account's default policy, never widen it.
- **Retries and ids.** The daemon reuses an id only when it got no answer at all (the connection
  dropped before any response). A retry after a failure it did receive (`5xx`, `429`, a
  mid-stream error) uses a new id. A `409` answer to a same-id retry means one of two things:
  - **in flight** (no charge yet): back off (honouring `Retry-After`) and retry with the same id
    until the answer is charged or released, for at most 2 minutes; then the turn fails with a
    "result lost, charge pending" message and the usage reconciliation books the charge later;
  - **charged** (the first attempt ran, but its result was lost): book the charge, then retry the
    call under the existing retry rules with a **new** id, through the local caps like any call.
- **What the client reads** besides the stream: the final usage chunk with `usage.cost_micro`
  and `usage.currency` (`AUD` or `USD`, the account's billing currency, cloud plan
  [O16](https://github.com/Densetsu152637/Imperium-Cloud/blob/main/docs/plans/imperium-cloud.md#o16-ledger-currency-and-exchange)),
  the amount the ledger actually charged, which the
  [cost accounting](../04-models-and-routing.md#cost-accounting) records instead of a local price
  lookup. Rows of kind `imperium` take no `[endpoints.imperium.pricing]`; a price there is
  ignored with a warning, since the gateway's charge is the truth.
- **Errors** the client maps: `401` (key revoked: prompts sign-in again, never retried), `402`
  (balance or a cloud cap used up: a budget stop, never retried, never escalated), `429` (rate
  limit: the existing backoff, honouring `Retry-After`), `403` (the request asked for a weaker data
  policy than the account default: reported, never retried), `409` (above), `451` (no provider
  meets the request's data policy or region: reported, never retried with a weaker policy), and
  `5xx` (the existing retry rules).
- **One account per daemon.** `valid_endpoint_id` keeps `imperium` usable as an id; an endpoint
  of kind `imperium` under another id is refused at load, so there is one cloud account per
  daemon and one place to look. Multiple accounts are not a goal.
- **The key is bound to its endpoint.** A `{ secret = "imperium.*" }` reference is accepted only
  on the `imperium` endpoint, and only with its locked host. Any other endpoint, of any kind,
  naming an `imperium.*` secret is refused at load, and every consumer of `[endpoints]` (chat,
  `[media]` services in `crates/imperium-core/src/state/create.rs`, evaluation, onboarding)
  resolves the key through that one check, so the key can only ever be sent to the Imperium host.
- **The `imperium.*` namespace is reserved at the `SecretStore` boundary**, not only in
  `[endpoints]`, because other `SecretRef` consumers could otherwise read the key or overwrite
  it. Those consumers today are MCP servers (`bearer_secret`, `secret_env` and the `secrets` map
  that `mcp.save` and `mcp.install` write, in `crates/imperium-config/src/mcp_servers.rs` and
  `crates/imperium-core/src/connectors.rs`), the registry's `secret_ref` settings
  (`web.api_key`, `web.brave_key`, `web.tavily_key`, `web.kagi_key`, `web.exa_key` in
  `crates/imperium-config/src/registry.rs`), and any later setting of kind `secret_ref`.
  - Only two typed handles can load or store an `imperium.*` name: `CloudSecrets`, held by the
    `cloud` module, and `RemoteSecrets`, held by the remote (relay) module. The general
    `SecretStore` API refuses those names for both reading and writing.
  - `secret_ref` parsing, registry `SecretRef` settings, MCP server configuration and config
    load all refuse an `imperium.*` name with a clear error, so an MCP server, a web search key
    or a hand-edited config can never resolve, store or replace the Imperium key.
  - The reserved names are `imperium.cloud` (the device key), `imperium.cloud.limits_key` (the
    key that signs `limits.json`, [1.5](#15-budgets-and-hard-caps-on-both-sides)) and the remote
    module's names.
  - This depends on Imperium-AI's RPC gate audit pull request, which also puts `mcp.save`,
    `mcp.install` and `mcp.remove` behind the desktop-app gate, so a plain token holder cannot
    register an MCP server at all.

The account calls live in a new crate `imperium-cloud-api` (wire types, shared with the cloud
repository, [O10](https://github.com/Densetsu152637/Imperium-Cloud/blob/main/docs/plans/imperium-cloud.md#o10-repository-shared-types-and-names)) and a client module in
`imperium-core`:

| Call | Gateway route | Used for |
| --- | --- | --- |
| Catalogue | `GET /v1/models` (OpenAI-compatible, with Imperium fields) | the model picker |
| Balance | `GET /v1/account/balance` | the panel, the low-balance alert |
| Usage | `GET /v1/account/usage?from&to&group_by` | the Usage panel |
| Caps | `GET /v1/account/limits` | showing the cloud caps; there is no write route for a key |
| Notices | `GET /v1/account/notices` | security notices (recovery attempt, new key or device, cap change, deletion request), [1.4](#14-usage-and-balance-in-the-app) |
| Sign-up and sign-in | `GET /oauth/authorize` (system browser, loopback redirect with PKCE), `POST /oauth/token` | sign-up and sign-in from the app ([1.2](#12-sign-in-and-key-handling)) |
| Device sign-in | `POST /oauth/device/code`, `POST /oauth/token` | headless and server sign-in |
| Revoke | `POST /v1/keys/self/revoke` | sign-out |

### 1.2 Sign-in and key handling

- **An account is required (user decision 2026-11-29).** "To use imperium-cloud, users must
  create an account with Imperium on the app (they can login with google or with something
  similar)." Every Imperium Cloud feature (the `imperium` endpoint, the
  [remote relay](https://github.com/Densetsu152637/Imperium-Cloud/blob/main/docs/plans/remote-relay.md))
  needs a signed-in account; nothing local does.
- **Tiers (user decision 2026-11-29).** A free account tops up a prepaid wallet for the
  `imperium` endpoint; the paid tier ("$2-5 a month") adds the hosted phone relay (cloud plan
  [2.12](https://github.com/Densetsu152637/Imperium-Cloud/blob/main/docs/plans/imperium-cloud.md#212-account-tiers-and-the-relay-subscription)).
  The app shows the tier in Settings, Imperium Cloud, with **Subscribe** and **Top up** buttons
  that both open the processor's hosted page in the system browser; neither has an RPC an agent
  could call.
- **Account creation** ends with enrolling a passkey; every later sign-in that mints a key for
  this device shows a consent page and asks for a passkey assertion with user verification
  (a PIN or biometric, not only a touch).
- **Flow (desktop app and the CLI on a desktop).** Settings, Imperium Cloud, **Create account or
  sign in** (or `imperium cloud login`) starts an OAuth authorization request with PKCE and an
  RFC 8252 loopback redirect: the daemon listens on `127.0.0.1:<random port>` for the one
  redirect, to the fixed path `/oauth/callback` (the only redirect URIs the authorization server
  accepts are that path on `127.0.0.1` or `[::1]`, cloud plan 2.6), and the app opens Imperium's authorization page in the **system browser** (never the
  app's own Browser panel, which an agent can drive). There the user picks **Continue with
  Google** (or another enabled provider, [O6](https://github.com/Densetsu152637/Imperium-Cloud/blob/main/docs/plans/imperium-cloud.md#o6-identity-for-the-portal));
  a first sign-in creates the account. The redirect carries a code that the daemon exchanges,
  with its PKCE verifier and `state` checked, for a **device key**: an API key bound to this
  device, of kind `computer`, named after the machine, with its own caps. The loopback listener
  ignores (answers `400` to and keeps waiting after) any request with a wrong `state`, so a local
  process cannot abort the sign-in; it accepts the first request with the right `state` and
  closes then, or after 10 minutes.
- **Confirm the account before storing the key.** After the code exchange and before anything
  is written to the keychain or `config.toml`, the desktop app (or the CLI) shows the account the
  key belongs to, its email and its sign-in provider ("Signed in as `a@example.com` with
  Google"), read from the token response, and the user confirms it. If the user declines, or the
  dialog is closed, the key is revoked at once and nothing is stored. This stops an account
  substitution, where the browser completes the sign-in into an account the user did not mean
  (another Google account already signed in, or an attacker's), and the user's work would then
  be billed to and visible in that account.
- **Flow (servers and headless).** The OAuth 2.0 Device Authorization Grant (RFC 8628,
  [S12](https://github.com/Densetsu152637/Imperium-Cloud/blob/main/docs/plans/imperium-cloud.md#sources)):
  the CLI prints a user code and URL, and the user approves it in any browser where they are
  signed in, with a passkey assertion (user verification) bound to that code. The CLI then shows
  the account's email and provider and asks the user to confirm, as above.
- **Storage.** The key goes straight into the OS keychain as the secret `imperium.cloud`
  through the existing `SecretStore`, never into `config.toml` (which holds only the
  `{ secret = ... }` reference, written by `save_endpoint`), the data folder, or the logs. On
  Linux without a Secret Service the existing encrypted file fallback applies.
- **Shape.** Keys look like `imk_live_<32 base62><6 crc>` and `imk_test_<...>`: 32 random base62
  characters, then a 6-character base62 CRC32 of them (as GitHub's tokens carry), so secret
  scanners match them with almost no false positives and the daemon rejects a mistyped or
  truncated key before sending it. A device key unused for 90 days expires in the cloud (a `401`,
  which prompts sign-in again). The fixed prefix lets the daemon redact them: a redaction pass masks the pattern in tool output and tool-call arguments
  before they enter a transcript, in assistant text, in events (`permission_requested` included),
  in every log line and error, and in exported sessions. `Debug` of the key type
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
    ([O11](https://github.com/Densetsu152637/Imperium-Cloud/blob/main/docs/plans/imperium-cloud.md#o11-server-mode-sign-in)).
- **Safety floor.** `imperium cloud login|logout|limits` and `imperium secret set|delete
  imperium.*` join the floor's always-ask list, and `<data>/cloud/` joins its protected paths, so
  an agent's attempt asks the user every time and the `permission_requested` event is marked
  `user_only` (the `imperium mcp-serve` harness then refuses to answer it). The floor is a speed
  bump, not a boundary ([05](../05-tools-and-isolation.md) says so for `web.*`): an agent running
  as the user can read the keychain. That is why the hard limits live on the key, in the cloud,
  where nothing on the machine can raise them (see [5.1](https://github.com/Densetsu152637/Imperium-Cloud/blob/main/docs/plans/imperium-cloud.md#51-threat-model)).
- **Sign-out** revokes the device key at the gateway first, then deletes the secret and the
  endpoint entry. With no network, the secret is deleted and the revocation is queued and
  retried, and the panel says the key is still valid until it is revoked or the user revokes it
  in the web portal.

### 1.3 Model catalogue

- `cloud.catalogue` fetches `GET /v1/models` when the panel or the picker opens, at most once per
  hour otherwise, and only while signed in. It is cached in `<data>/cloud/catalogue.json`.
- Each entry carries the OpenAI fields plus `pricing` (micro-units of the account's currency per
  million input, cached input, output and reasoning tokens, with `currency` and the
  `price_version` it was converted at: the provider's own USD prices converted at that day's
  rate, since Imperium's 1 to 2% fee is taken at top-up, not per token, as the cloud plan's
  [O4](https://github.com/Densetsu152637/Imperium-Cloud/blob/main/docs/plans/imperium-cloud.md#o4-pricing-margin)
  decides), `context_window`,
  `max_output`, capabilities (`tools`, `vision`, `reasoning`, `prompt_caching`), and `data_policy`
  per provider route (`trains_on_data`, `retention_days`, `zdr`, `regions`).
- **Catalogue rows never enter routing on their own.** The user adds a model to the
  [model table](../04-models-and-routing.md#routing) from the picker, which writes a
  `[[models.catalog]]` row with `location = "cloud"`, the tier the user picks (suggested from the
  catalogue), tags from the capabilities (`vision`, `reasoning`, `no-tools`), and
  `context_window`. So a paid model is only ever reached through a row or a rule the user made,
  and `prefer = "local"` keeps local models first as before.

### 1.4 Usage and balance in the app

- **Currency display (owner decision 2026-11-29):** "make it region specific, so if the user is
  in US then it follows US pricing, when in AUS it shows the australian pricing. As an
  alternative, any default $ amount is shown with $ (US) so the user knows it is in US and not
  AUD". Every amount the app shows, in Settings, the Usage panel, the model picker, alerts,
  notices and the CLI, is in the account's billing currency from `cloud.status` and carries an
  unambiguous symbol: **"A$"** for AUD and **"US$"** for USD, never a bare "$". One formatting
  function in `crates/imperium-core/src/cloud/` renders every amount, and the desktop uses the
  same rule through the generated protocol types. Before the first top-up sets the currency,
  amounts (such as default caps) are shown in US$. Local caps (1.5) are held in the account's
  currency.

- **Settings, Imperium Cloud** (desktop): signed-in account and device name; balance; spend this
  day, week and month; the cloud caps (read from `GET /v1/account/limits`) next to the local
  caps; the data policy; a **Top up** button that opens the portal's checkout page in the system
  browser (that page itemises the credit, the payment and tax fees at cost, and Imperium's fee,
  with a minimum top-up of A$25 or US$25, and at the first top-up offers auto top-up as an
  explicit, unticked opt-in with a pre-filled US$50 or account-currency-equivalent monthly
  maximum, cloud plan O12 and 2.7); **Sign out**; and the disclosure ([1.8](#18-disclosure-in-the-app)).
- **Subscription:** the relay tier is monthly only and starts with a 7-day free trial; Settings,
  Imperium Cloud shows the trial's end date and a one-click **Cancel trial** button that opens
  the processor's customer portal on its cancel step in the system browser, and the trial
  reminder arrives as a notice before conversion (cloud plan 2.12).
- **Usage panel:** the existing panel ([07](../07-desktop-ui.md)) gains the gateway's charged cost
  per model for `imperium:` rows. Local records stay the source for the charts; the gateway's
  `usage` call reconciles them, and a gap over 2% is shown as a notice.
- **Alerts:** a low-balance alert at a user-set amount (default 20% of the last top-up), through
  the existing `notify` path and Settings, Notifications.
- **Security notices:** while signed in, the daemon reads `GET /v1/account/notices` at start and
  every 5 minutes, and shows each new notice (a recovery attempt, a new key or device, a cap or
  auto top-up change, a key frozen after losses, a deletion request) through `notify` and in
  Settings, Imperium Cloud, with a link to the portal to cancel or revoke. The cloud also emails
  them, but the app is the channel that still works when the user's email account is the thing
  compromised (cloud plan 2.6).
- **CLI:** `imperium cloud status` and `imperium cloud usage`.

### 1.5 Budgets and hard caps on both sides

Three layers, each able only to make the others stricter:

1. **Cloud caps (authoritative).** Per account and per key: a monthly spend cap, a daily spend
   cap, a per-request cost cap, and a concurrency cap. They are set only in the web portal,
   behind the account's own sign-in and a passkey assertion with user verification bound to the
   new cap values (no "recently re-authenticated" window). No API key has a scope that
   can change them. The gateway refuses a request whose worst-case cost would cross any of them
   (`402` with the cap named).
2. **Local hard caps.** `cloud.set_limits` keeps per-day, per-month and per-session spend caps
   for the `imperium` endpoint in `<data>/cloud/limits.json`, written only by the daemon. They are
   not in `config.toml`, because a shell write to that file is not checked by the floor. They are
   enforced by a **reserve/release** API on the engine's `BudgetGate`
   (`crates/imperium-engine/src/budget_gate.rs`, which today checks without reserving; the new
   `reserve` and `release` methods get default no-op bodies, so the other implementors,
   `Ceilings` in `crates/imperium-core/src/eval/record.rs` and the test gates in
   `crates/imperium-engine/tests/`, keep compiling unchanged): before
   every model call, compaction (which does not pass the gate today) and subagent spawn on an
   `imperium:` model, the gate reserves the call's worst case (prompt tokens times the input
   price, plus `max_tokens` times the output price, plus the thinking budget, priced from the
   cached catalogue, since `imperium` rows carry no local pricing), and the call releases it to
   the gateway's charge when it ends. A call that ends with no final usage chunk keeps its worst
   case booked until the `usage` reconciliation corrects it. The API path's existing
   `reserve_api_call` uses the same catalogue prices. A used-up local cap blocks, like a `block`
   budget. Only the gate in [1.2](#12-sign-in-and-key-handling) may raise one; a
   `cloud.set_limits` call that raises any cap is treated as a raise as a whole. The daemon signs
   `limits.json` with the key `imperium.cloud.limits_key`, a reserved name only `CloudSecrets`
   can load ([1.1](#11-the-imperium-endpoint-kind)). A missing or
   badly signed `limits.json` after sign-in counts as tampering and blocks cloud calls until the
   user resets the caps through the gate. Like every local control, this stops mistakes and the
   plain case, not a determined agent (see G4).
3. **Budgets (existing).** `[budgets]` work as today with `scope = "endpoint", target = "imperium"`
   or `scope = "model", target = "imperium:<id>"`, counting the gateway's charged cost. They keep
   their `warn`, `ask` and `block` actions. They are the user's soft controls. Since they live
   in `config.toml`, they are not relied on as the hard limit.

The per-session cap defaults to a small amount, so a runaway loop in one session stops early
([O13](https://github.com/Densetsu152637/Imperium-Cloud/blob/main/docs/plans/imperium-cloud.md#o13-default-local-caps)).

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
- **The OpenAI-compatible local API** (`source = "api"`) **cannot use `imperium:` rows unless
  the user opts in** through the gate of [1.2](#12-sign-in-and-key-handling) (Settings, Imperium
  Cloud, "Allow the local API to use Imperium Cloud models"). The opt-in is stored in the signed
  `limits.json`, so it is a raise like any other: only the desktop app or the user's own process
  can turn it on, and any local caller but a paired phone can turn it off. Without it, a local
  API request that names or routes to an `imperium:` model gets an error naming the setting, and
  routing for `source = "api"` skips `imperium:` rows. This matters because a local API token
  holder is any program the user gave a token to, which should not be able to spend the user's
  wallet by default. With the opt-in, its `source` budgets apply. The local API's token never
  reaches the gateway.
- **Knowledge agents, compaction and titles** count like any call; title calls use the
  session's model as today and are tiny.

### 1.7 How agents are kept away from billing

| Agent attempt | What stops it |
| --- | --- |
| Call `cloud.sign_in_*`, `sign_out`, raise a limit, `open_top_up` | Desktop-app or user-process gate (`-32005`); no agent tool maps to these |
| Run `imperium cloud login`, `limits`, `secret set imperium.*` in a shell | Safety floor asks every time, `user_only`, so no harness answers it |
| Write `<data>/cloud/limits.json` or the catalogue | Floor-protected path; the daemon signs the file with a key in the keychain and treats a bad signature or a missing file as "no cloud calls". An agent that reads the keychain can still forge or roll back the file: the cloud caps are the real limit |
| Delete the keychain entry with OS tools (a forced sign-out) | Not prevented locally; the key stays valid in the cloud until revoked, and the panel shows "signed out locally" |
| Point another endpoint (or a `[media]` service) at an attacker host with `api_key = { secret = "imperium.cloud" }` | Refused at load: `imperium.*` secrets resolve only for the `imperium` endpoint and its locked host |
| Name `imperium.cloud` in an MCP server's `bearer_secret`, `secret_env` or `secrets`, or in a `web.*_key` setting, to read the key or overwrite it | Refused at the `SecretStore` boundary: only `CloudSecrets` and `RemoteSecrets` can load or store `imperium.*` names; `mcp.save`, `mcp.install` and `mcp.remove` are also behind the desktop-app gate (the RPC gate audit) |
| Call `imperium:` models through the local OpenAI-compatible API with a token | Refused unless the user opted in through the gate ([1.6](#16-interplay-with-routing-fallback-and-budgets)) |
| Edit `[endpoints.imperium]` or `[budgets]` in `config.toml` by shell | Not reliably caught locally; the cloud caps on the key still hold, and `base_url` changes of an `imperium` endpoint are refused unless they match the built-in host or a host the desktop gate approved |
| Read the key from the keychain and call the gateway directly | The key's cloud caps hold; spend shows in the portal; the per-request cap bounds each call |
| Buy credits | Impossible from the app: purchases happen only on the payment processor's hosted page in the system browser, after the user signs in to the portal |
| Spend fast through many subagents | `CallGate` checks the worst case of every call; the gateway reserves before each call, so racing calls cannot overdraw ([2.5](https://github.com/Densetsu152637/Imperium-Cloud/blob/main/docs/plans/imperium-cloud.md#25-metering-and-usage-ledger)) |

### 1.8 Disclosure in the app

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

## 2. Stages

Each stage is one pull request against `experimental`. Client stages run against the fake gateway
(stage C1), so they do not wait for the cloud. Statuses are all `pending`. The cloud stages K0 to
K9 are in the cloud plan.

**Security (user directive 2026-11-29: "ensure that encryption and security is triple checked on
every surface").** Every client stage follows the cloud plan's
[three-check rule](https://github.com/Densetsu152637/Imperium-Cloud/blob/main/docs/plans/imperium-cloud.md#53-data-protection-and-the-three-check-rule).
Each change to the gates, key handling, redaction, the loopback listener or the endpoint binding
gets three checks before merge:

1. **Author tests:** the stage's negative tests.
2. **Automated scanning:** this repository's existing `cargo-deny` and advisory jobs, plus a
   fuzz target for every parser of gateway responses and redirects.
3. **Independent security review:** by a reviewer who did not write the change, tiered by
   surface as in the cloud plan: the strongest available reviewer for key handling, sign-in and
   the endpoint and `SecretStore` binding; a standard independent reviewer for the other gates
   and redaction. All three checks apply to every one of these surfaces.

The Imperium key never touches disk outside the OS keychain, and every request to the gateway
uses TLS with certificate verification on.

### Stage C1: cloud API types and a fake gateway

- Objective: the wire types of [1.1](#11-the-imperium-endpoint-kind) as a crate, and a fake
  gateway that implements them for tests, like `imperium-github-fake`.
- Depends on: none.
- Owned paths: `crates/imperium-cloud-api/` (new), `crates/imperium-cloud-fake/` (new),
  `Cargo.toml` (workspace members).
- Acceptance checks: the fake serves `/v1/chat/completions` (streaming with a final usage chunk
  carrying `cost_micro` and `currency`, tool calls, an injected mid-stream failure), `/v1/models`, the
  account routes (notices included), a token response naming the account's email and provider,
  keys in the `imk_test_` format with a valid CRC suffix, the authorization-code flow with PKCE and a loopback redirect (approve, deny,
  wrong `state`, wrong verifier), the device flow (approve, deny, expire, `slow_down`) and
  scripted `401`, `402`, `403`, `429`, `451`, an in-flight `409` and a charged `409` for a reused
  request id; it records every request so tests can assert
  headers and bodies; a **contract-test suite** in `imperium-cloud-api` (feature `contract`),
  parameterised by base URL and test key, runs against the fake here and against the real
  service in the cloud repository (stages K1, K2, K9); `cargo test -p imperium-cloud-fake`
  passes in CI.
- Status: pending. Outcome: none.
- Handoff notes: keep `imperium-cloud-api` free of app dependencies so the private repository can
  depend on it by git revision ([O10](https://github.com/Densetsu152637/Imperium-Cloud/blob/main/docs/plans/imperium-cloud.md#o10-repository-shared-types-and-names)).

### Stage C2: the `imperium` endpoint kind

- Objective: model calls to `imperium:<model>` through the existing client, with effort mapping,
  request ids, error mapping, gateway-charged cost into usage and budgets, the base-URL lock, the
  binding of `imperium.*` secrets to the `imperium` endpoint, the reserved `imperium.*`
  namespace at the `SecretStore` boundary, and an egress recorder for tests.
- Depends on: C1, and Imperium-AI's RPC gate audit pull request (which gates `mcp.save`,
  `mcp.install` and `mcp.remove`).
- Owned paths: `crates/imperium-config/src/settings.rs`, `crates/imperium-config/src/endpoints.rs`,
  `crates/imperium-config/src/secrets.rs`, `crates/imperium-config/src/mcp_servers.rs`,
  `crates/imperium-config/src/registry.rs`, `crates/imperium-core/src/connectors.rs`, `crates/imperium-models/src/`,
  `crates/imperium-core/src/openai/`, `crates/imperium-core/src/state/create.rs` (the `[media]`
  key resolution), `crates/imperium-core/src/budgets.rs`, tests beside them.
- Acceptance checks: a session on `imperium:test/model` against the fake streams text and runs a
  tool; `reasoning.effort` is sent with `max` intact; a connection dropped before any response is
  retried with the same `Imperium-Request-Id`, and a retry after a received `5xx` uses a new one;
  an in-flight `409` is retried with the same id after a back-off until it resolves; a charged
  `409` books the charge and the call is retried once with a new id through the local caps;
  `402` stops the turn with a budget message and triggers no escalation; the usage record holds
  the fake's charged cost; a changed `base_url` sends no key (T9); an `openai` endpoint, and a
  `[media]` service, whose `api_key` names `imperium.cloud` are refused at load and send nothing
  (T9); with the built-in Imperium host pointed at a recording fake and no `imperium` endpoint, a
  full session records no connection (G1); the reserved namespace (security audit round 1): an
  MCP server whose `bearer_secret`, `secret_env` or `secrets` names `imperium.cloud`, and a
  `web.api_key` (or any `web.*_key`) setting of `imperium.cloud`, are refused at config load and
  at `secret_ref` parsing, and the general `SecretStore` API refuses to read or write any
  `imperium.*` name while `CloudSecrets` can; a key with a wrong CRC suffix is refused before
  any request; CI green.
- Status: in progress, pending merge (PR #382). Outcome: none yet. Deviations from this text:
  - **Reserved namespace:** only `imperium.cloud` and `imperium.cloud.*` are guarded at the
    `SecretStore` boundary (`CloudSecrets` alone reads or writes them, and the free keychain
    functions refuse them too); the remote module's names are guarded when that module defines
    them. Other `imperium.*` names (the keychain probe, `imperium.ratio.*`) still go through the
    general store.
  - **Currency (interim rule):** budgets aimed at the `imperium` endpoint count in the account's
    billing currency (the `cost_usd` fields hold that amount, with `cost_currency` beside it,
    protocol 0.81); C5 converts for budgets that mix currencies.
  - **Local API:** `imperium:` rows are refused by the local OpenAI-compatible API until the C5
    opt-in exists (1.6); the session-search embedder refuses them too.
  - **Charged conflict:** the client returns it with the charge; the turn books it, checks the
    budgets again, and retries once with a new id only if they allow.
  - **Charge bookkeeping:** a charge that comes with a failure is booked through
    `BudgetGate::record_charge` before the gate is asked again (the event that follows is for
    display only); a `200` stream with no readable charge is marked cost-unknown and booked as a
    call of unknown cost, never as free.
  - **For C4/C5 (desktop):** no desktop consumer reads `model_call_completed.cost_currency` yet
    (`sessions.ts`, `ModFrame.tsx` and the Usage panel still read `cost_usd` alone). When C4/C5
    show amounts, treat a missing `cost_currency` as `null`, meaning US dollars priced locally,
    and render every gateway amount through the one currency formatting function of 1.4.

### Stage C3: sign-in, key handling and gates

- Objective: account creation and sign-in from the app (loopback PKCE in the system browser),
  device sign-in for headless use, keychain storage, sign-out with revocation, the `cloud.*`
  protocol methods with their gates, the floor additions, and `imk_` redaction.
- Depends on: C2.
- Owned paths: `crates/imperium-core/src/cloud/` (new), `crates/imperium-core/src/rpc/`,
  `crates/imperium-protocol/` (a protocol minor bump, recorded in
  [02](../02-architecture.md)), `crates/imperium-policy/src/permissions.rs`,
  `crates/imperium-cli/src/` (`imperium cloud login|logout|status|usage`).
- Acceptance checks: sign-in against the fake, by both the loopback flow and the device flow,
  stores the key under `imperium.cloud` in `MemorySecrets` and writes only the reference to
  `config.toml`; the loopback listener binds only `127.0.0.1`, ignores a redirect with a wrong
  `state` and keeps waiting, accepts the first correct one and closes; a sign-in for an existing account with a live provider session but no passkey mints no key; the system browser, not the Browser panel, is opened; an agent's command, a mod
  frame, a paired phone and a token holder get `-32005` on every write method; the CLI commands
  hit the floor and the request is `user_only`; a key passed through a tool result, a tool-call
  argument, assistant text, a `permission_requested` event, an error, a log line and a session
  export appears nowhere unmasked (G3, T1); sign-out calls revoke, then deletes the secret;
  security audit round 1: after the code exchange nothing is stored until the user confirms the
  shown email and provider, and declining (or closing the dialog) revokes the key at the fake and
  leaves the keychain and `config.toml` unchanged, for both the loopback and the device flow; the
  loopback redirect uses the fixed `/oauth/callback` path; a token holder's `mcp.save` naming an
  `imperium.*` secret gets `-32005` from the gate and, from the desktop app, a refusal from the
  reserved namespace; a notice served by the fake's `GET /v1/account/notices` reaches `notify`;
  CI green. These tests show the gates stop the plain case; they do not claim to stop an agent that
  evades them (G4).
- Status: in progress, pending merge. Outcome: none yet. Deviations from this text:
  - **Protocol 0.82.** `cloud.sign_in_start` takes `flow` (`loopback` or `device`) and
    `cloud.sign_in_poll` takes `confirm`, which answers the account question (`true` stores the
    key, `false` revokes it). A sign-in belongs to the connection that started it: only that
    connection may poll or confirm it, and closing it declines the sign-in (any key revoked), which
    is how "the dialog is closed" reaches the daemon. A new sign-in declines one still running, so
    two can never race to store a key; a second sign-in while signed in is refused.
  - **The system browser** is opened by the daemon (`OpenUrl`, the operating system's opener),
    since the desktop and the CLI share it on a desktop; the URL is returned too, for the CLI to
    print. `cloud.catalogue` is left to C4, which owns the catalogue.
  - **`cloud.set_limits`** is gated (a raise as a whole when any cap is looser, the local API
    opt-in included) and records the caps in `<data>/cloud/limits.json`, unsigned; signing,
    defaults and enforcement are C5's. `cloud.open_top_up` takes `page` (`top_up` or `subscribe`)
    and opens `https://account.imperium-cloud.invalid/...` until O15 names the portal.
  - **Offline sign-out** keeps the key only under the reserved name `imperium.cloud.revoke_pending`
    (a new `CloudSecret`, one key per line) until a retried revocation (30 s, doubling to 15 min,
    also at daemon start) goes through; the retry contacts only the revoke route.
  - **Notices** are announced as the `cloud.notice` notification (not to a paired phone) and kept
    for `cloud.status`; the desktop's display and the operating-system notification are C5/C6's,
    with the panel. Notices seen are remembered in `<data>/cloud/notices.json`.
  - **Redaction** is done at the session's event recorder (every event, before the journal, the
    history and clients; streamed text is held back across pieces so a split key is masked), at
    a tool's output before the model sees it, in every outgoing frame and RPC error, in exports,
    and in the daemon's log writer.
  - **Floor:** `<data>/cloud/` joins the protected folders through `protect_dir_for_user` (a write,
    or a command naming it, asks every time and is `user_only`); `imperium secret set|delete` was
    already floored, and `imperium secret set|delete imperium.*` is now also `user_only`.
  - **Fake:** `AuthorizeOutcome::NoPasskey` (the consent page mints nothing without a passkey
    assertion) and `FakeCloud::minted_keys` were added for the "no passkey, no key" check.
  - **Security audit round 1 of C3.** A key cut short still holds its secret body (the checksum
    is public), so redaction masks `imk_live_`/`imk_test_` followed by any run of 16 or more
    base62 characters, and a streamed tail is masked when the stream ends. Keys are masked
    before every truncation (`truncate_chars`, a command's output tail, a long line cut by
    `read_file`, a page of a background command's output, whose cut edges are masked too) and
    once more in every model request's messages, so a key in a user prompt, hook context or
    instruction file never reaches a model. A paired phone's `cloud.status` has no account, key
    hint or notices. A sign-in whose connection closes while it starts is cancelled; a declined
    sign-in lets a token request already sent finish and revokes the key it minted. The loopback
    listener drops its oldest idle reader at the cap, so the browser's redirect always gets
    through. `cloud.usage` answers are reused for 30 seconds.
  - **Re-audit of C3.** A base62 run ends where another key's prefix begins (`imk` is base62
    itself), so keys back to back, or a key right after the start of one, are each masked, in
    whole text, streamed text and pages alike. A key still waiting for its confirmation when the
    daemon stops is queued under `imperium.cloud.revoke_pending` rather than lost.
  - **For C5 and C6.** `protect_dir_for_user` reads the command line for the folder's path, a
    substring speed bump: `cd`, environment variables, globs and symbolic links evade it (the G4
    residual). C5 must sign `limits.json` before it enforces the caps in it. Background commands'
    output is kept in memory only (and masked when read); no log of it is written to disk, so
    there is nothing further to mask there now: C6 checks again if one is added.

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
- Status: in progress, pending merge. Outcome: none yet. Deviations from this text:
  - **Protocol 0.83.** `cloud.catalogue` (`opened` true when the panel or picker was just opened,
    which fetches again; the result is empty and `signed_in` false when signed out, with no
    request made) and a new write method, `cloud.add_model` (`id`, `tier`): the Models panel had
    no way to write a `[[models.catalog]]` row (structured lists are edited in the file), so the
    picker needs one. The daemon builds the row from its own cached entry, never from the
    caller's text, and the call has the sign-in gate (the desktop app or the user's own process;
    `-32005` to anyone else), since a paid model is reached only through a row the user made.
    The desktop's own connection allows it (`apps/desktop/src-tauri/src/runtime_call.rs`), and
    `imperium-config` gains `save_catalog_entry`, which appends the row to the user's
    `config.toml` keeping its comments and is undone if the file no longer loads.
  - **Cache and fetch.** `<data>/cloud/catalogue.json` holds the entries, the time and the key's
    hint (never the key); a cache from another key is not used. Fetches are never closer than
    two seconds apart, whoever asks, so a paired phone (which may call `cloud.catalogue`) cannot
    turn `opened` into a stream of gateway calls. A failed fetch answers the earlier catalogue as
    `stale` with the reason. Entries whose id is not plain text are dropped, since an id becomes
    a spec in the user's config.
  - **Catalogue file unsigned.** Section 1.7 has the daemon sign the catalogue file; in C4
    `catalogue.json` is unsigned. Signing lands in C5 with `limits.json`, with the same keychain
    key. A forged cache can misstate prices or data policy but cannot make a row routable: adds
    are gated, ids are validated and specs are pinned to `imperium:`. It can still list a model the user never saw in the real catalogue; adding it writes a row the gateway refuses if the model does not exist.
  - **Refetch trigger.** Section 1.3 says the catalogue is fetched when the panel or the picker
    opens; only the picker sends `opened: true`, once per opening. The Models panel does not
    fetch.
  - **Tier suggestion** is from the output price per million tokens (under 1.50 basic, under 6
    standard, under 20 strong, else frontier, in the account's currency); the catalogue has no
    tier of its own. The user picks the tier that is written.
  - **Prices** are formatted once, in `crates/imperium-core/src/cloud/money.rs`, and the desktop
    shows the daemon's strings. A row on the `imperium` endpoint shows *billed by Imperium
    Cloud* in the Models panel rather than a local price (the gateway's charge is the cost).
  - **Routing** needed no change: routing reads only `[[models.catalog]]` rows, so a catalogue
    entry is data until `cloud.add_model` writes it; the unit test in
    `crates/imperium-core/src/cloud/catalogue_tests.rs` runs real routing over every tier,
    location and tag with `prefer = "cloud"` and a cheaper catalogue model, before and after
    the add.

### Stage C5: usage, balance and local hard caps

- Objective: the Settings panel, the Usage panel's charged costs and reconciliation notice, the
  low-balance alert, and local caps in `<data>/cloud/limits.json` enforced by a reserve/release
  `BudgetGate` API that also covers compaction.
- Depends on: C3 and C4 (catalogue prices for the worst case).
- Owned paths: `crates/imperium-core/src/cloud/`, `crates/imperium-core/src/budgets.rs`,
  `crates/imperium-engine/src/budget_gate.rs`, `crates/imperium-engine/src/agent/compaction.rs`,
  and the reserve/release call sites `crates/imperium-engine/src/agent.rs`,
  `crates/imperium-engine/src/agent/turn.rs`, `crates/imperium-engine/src/agent/delegation.rs`
  and `crates/imperium-engine/src/agent/sampling.rs`; `apps/desktop/src/` (Settings, Imperium
  Cloud; Usage).
- Acceptance checks: a session at its local session cap is stopped before the next call, and 20
  parallel subagents cannot pass a daily cap by more than one call's worst case (G5); a
  compaction on an `imperium:` model is reserved and can be blocked; a call ending with no usage
  chunk keeps its worst case booked; lowering a cap works from any local caller but the phone,
  raising (alone or mixed with lowering) works only through the gate (G4, plain case); a
  tampered or missing `limits.json` blocks cloud calls (rollback to an older validly signed copy
  is not detected locally; the cloud caps cover it); `catalogue.json` is signed with the same key, and a bad or missing signature blocks `cloud.add_model` and forces a refetch; the signing key is stored under the reserved
  name `imperium.cloud.limits_key` and the general `SecretStore` cannot read it; the local API
  (`source = "api"`) gets an error on an `imperium:` model and its routing skips `imperium:` rows
  until the user opts in through the gate, a token holder's attempt to opt in gets `-32005`, and
  after the opt-in the call runs under its `source` budgets; the existing `BudgetGate`
  implementors compile and pass unchanged; the panel shows the fake's balance; currency display:
  with the fake serving an AUD account, every amount in Settings, the Usage panel, the picker,
  alerts and `imperium cloud status` renders with "A$", with a USD account with "US$", and a test
  that scans every rendered amount (desktop snapshot and CLI output) finds no bare "$"; a local
  cap on an AUD account is checked against AUD charges; CI green.
- Status: pending. Outcome: none.

### Stage C6: opt-in experience, disclosure and docs

- Objective: the disclosure dialog and text of [1.8](#18-disclosure-in-the-app), the cloud badge,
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
