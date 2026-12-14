# 23 — Cloud API client

Status: decided by the owner on 2026-12-14 (roadmap node C1-MOVE; decision D34).

## Shape

| Piece | Where | Visibility |
| ----- | ----- | ---------- |
| `imperium-cloud-client`: wire types (`account`, `catalogue`, `chat`, `currency`, `error`, `key`, `oauth`, `policy`, `scenario`, `sse`), the route paths and `origin()` | `crates/imperium-cloud-client` | public |
| The app's HTTP clients: chat in `imperium-models` (`imperium.rs`), account, catalogue and sign-in in `imperium-core` (`cloud/`) | this repository | public |
| `imperium-cloud-fake`: the scriptable fake gateway the app's tests run against | `crates/imperium-cloud-fake` | public, dev-only |
| `imperium-cloud-api`: the same wire types plus the async contract-test suite (`contract::run_contract`) | Imperium-Cloud, `crates/imperium-cloud-api` | private |

The public crate depends on no other Imperium crate and holds no server logic: no routing, no
ledger, no provider adapters. It is the documented API surface as Rust types. The key format
(`imk_live_` and `imk_test_` with a checksum) and its log redaction (`redact`, `redact_window`,
`StreamRedactor`) are in `key`, so the daemon, engine, memory and the log writers mask keys with
one rule, and `imperium-api` takes `redact` and `redact_window` from there (11/0a keeps building
on that: its secret matcher calls the `imk_` rule rather than copying it).

## What moved

- The contract suite (`contract`, behind the old `contract` feature) and its `reqwest` and `tokio`
  dependencies moved to Imperium-Cloud. It was the part that exercised every route and error
  case, and the real service's acceptance test (K1) is built on it.
- The fake gateway's conformance test (the suite run against the fake) went with it. The fake's
  own behaviour tests stay (`crates/imperium-cloud-fake/tests/fake.rs`).

## Keeping the two copies in step

Imperium-Cloud holds a full copy of the wire types, taken from this repository's source at the
move, so its server builds on its own. Neither repository depends on the other. A wire change is
made in both: here for the app and the fake, there for the service and its suite. Until a
cross-repository check exists, the guard is review: a pull request that changes
`crates/imperium-cloud-client/src` names the matching Imperium-Cloud pull request, and the K1 and
C7 smoke runs exercise the app against the real service.

## Open

- Fake conformance: the fake no longer runs the contract suite in this repository's CI. A
  conformance run needs the suite and the fake in one place, for example Imperium-Cloud taking
  `imperium-cloud-fake` as a dev-dependency by git revision (this repository is public).
