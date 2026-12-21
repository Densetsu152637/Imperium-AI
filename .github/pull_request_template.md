<!-- markdownlint-disable-file MD041 -->
## Summary

What this pull request does, in two or three short sentences. Link the roadmap phase or issue.

## Linked issue

Fixes #

## Kind

Choose one and delete the other.

- [ ] Node PR. Base is the release train branch (`release/0.2.545`, or the next `release/<next version>`). Runs cheap CI only: lint, format, typecheck and docs.
- [ ] Train PR. Base is the integration branch. Bundles the node PRs and runs the expensive suites.

## Changes

-

## Behaviour

What users, clients, or other crates/packages now see. Note protocol, config, or mod-API changes.

## Validation

Node PR: list the cheap CI checks that ran and their result.

Train PR: list the expensive suites that ran (full tests, platform matrix, security checks) and their result.

Checks not run, and why:

- [ ] `bash scripts/check-rust.sh` (if Rust changed)
- [ ] `bash scripts/check-web.sh` (if TypeScript changed)
- [ ] `bash scripts/check-python.sh` (if Python changed)
- [ ] Generated protocol types are up to date (if the protocol changed)

## Documentation

Docs updated in this PR, or why there is no documentation impact. If this PR changes UI, name the journeys it updates under `docs/journeys/` and confirm it follows `docs/22-ui-design-principles.md`.

## Risk and rollback

What could break, and how to undo this change (revert commit, config switch, or data step).

## Remaining work and risks

Follow-ups, known limitations, open questions.

## Checklist

- [ ] Base is the release train branch for a node PR, or the integration branch for a train PR
- [ ] Affected docs are updated, or the PR says why none need it
- [ ] No secrets, tokens, keys or private paths are in the diff or the description
- [ ] If this is a security PR, the description names the OS coverage it needs (Windows, Linux and macOS as the repository requires) and the result on each
