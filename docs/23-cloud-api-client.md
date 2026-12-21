# 23 — Cloud API client

Status: decided by the owner on 2026-12-14 (roadmap node C1-MOVE; decision D34).

## Shape

| Piece | Where | Visibility |
| ----- | ----- | ---------- |
| `imperium-cloud-client`: wire types (`account`, `catalogue`, `chat`, `currency`, `error`, `key`, `oauth`, `policy`, `scenario`, `sse`), the route paths and `origin()` | `crates/imperium-cloud-client` | public |
| The app's HTTP clients: chat in `imperium-models` (`imperium.rs`), account, catalogue and sign-in in `imperium-core` (`cloud/`) | this repository | public |
| `imperium-cloud-fake`: the scriptable fake gateway the app's tests run against | `crates/imperium-cloud-fake` | public, dev-only |
| `imperium-cloud-api`: the same wire types plus the async contract-test suite (`contract::run_contract`) | Imperium-Cloud, `crates/imperium-cloud-api` | private |

The public crate depends on no other Imperium crate and holds no service internals: no routing, no
ledger, no provider adapters. It does carry public protocol rules (OAuth form parsing, loopback
redirect checks, error status codes), because the app and the fake need them. It is the documented API surface as Rust types. The key format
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
move, so its server builds on its own. This repository does not depend on Imperium-Cloud.
Imperium-Cloud depends on this repository only for tests: `imperium-cloud-fake` is a
dev-dependency of its `imperium-cloud-api` crate, by git revision, and a Cloud test runs the
contract suite (`contract::run_contract`) against the fake. That test is the fake's conformance
check and the wire-compatibility check: the fake serialises with this crate's types and the
suite parses with the Cloud copy's types. A wire change is made in both repositories; a pull
request that changes `crates/imperium-cloud-client/src` or the fake names the matching
Imperium-Cloud pull request, which bumps the pinned revision. The K1 and C7 smoke runs exercise
the app against the real service.
