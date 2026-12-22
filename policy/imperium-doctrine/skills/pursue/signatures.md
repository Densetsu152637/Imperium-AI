# Failure signatures

Role: root. Lane: core. Load when: registering, expiring or reading a CI failure signature (contract `doctrine-signatures/1`).

A signature ties one exact CI failure to the open PR that fixes it, so the failure costs no model turn while that PR is open. The example's PR number, test and line are illustrative:

```json
{ "id": "SIG-570-a", "repo": "<owner>/<repo>",
  "match": { "test": "forced_colors_snapshot", "fileLine": "desktop/ui/theme.test.ts:88" },
  "owner": { "pr": 570, "label": "waits on #570" }, "added": "2026-12-20", "state": "live" }
```

## Fields

- `id` is unique in the register; `repo` is the repository that holds the owning PR; `owner.pr` is its number and `owner.label` the one line shown instead of the failure.
- `match` is either `test` plus `fileLine` (a `path:line`), or `logPattern` (one whole log line, at least 8 characters). There is no regex, so a broad pattern cannot swallow new failures.
- `state` is `live` or `expired`; an expired entry also records the date and whether its PR merged or closed. `checked` is when the owning PR was last read as open; `unreadable` records a failed read.

## Scope

Only CI job logs that root fetched are classified. A subagent's output and root's own local runs are never touched, so the agent fixing the owning PR, or a regression with the same signature, always sees the raw failure.

## Matching

- A failure log is split into blocks: runs of non-blank lines, after removing each line's job and step prefix and timestamp. A match must fall within one block.
- `test` plus `fileLine` matches when the block contains the test name as a whole word and the `path:line` as a whole path (at its start or after a directory separator) not followed by another digit. Another line number, a longer test name or a different path does not match.
- `logPattern` matches only a block line equal to it after trimming. The pattern inside a longer, different line does not match.

## What is hidden

Only the matched failure is ever hidden; a new failure printed beside it always reaches the model.

- A block is replaced whole by `classified: <label> (<id>; <n> line(s) hidden)` only when it holds nothing but that failure: at most 30 lines, no other line carrying a failure mark (failed, error, panic, assertion, traceback, `##[error]` and the like), and no source location other than the entry's own.
- Otherwise a `logPattern` match replaces just its equal lines, and a `test` plus `fileLine` match hides nothing.
- The unfiltered output is kept, and its location is shown once at the end.
- A match on an entry that may not hide keeps its full text under `re-check: <reason> (<id>); shown in full`.
- Every other block reaches the model unchanged.

## Expiry and staleness

Expiry never depends on memory. An entry hides only while its owning PR was read as open within the last 24 hours. Re-checking it (`sig expire` in the host mechanics) has three outcomes:

- If the PR has merged or closed, the entry becomes `expired`.
- If the PR is still open, the entry's `checked` time is renewed.
- If the PR state cannot be read, the entry is marked `unreadable`.

An expired entry, an unreadable one, and one not re-checked within 24 hours all stop hiding: their matches reach the model with a `re-check:` flag. Remove a signature when its failure is gone.

## Failing open

On a malformed or unreadable register, an invalid entry or any error, nothing is classified and the failure reaches the model. This is the only direction a signature may fail: it may show the model more, never hide a failure or allow an action.

## Relation to the flake register

The [flake register](../ci-and-hardware/SKILL.md#flake-register) covers a test that passes on rerun at the same revision. A signature covers a failure that keeps failing until its owning PR lands. Never use a signature to skip a rerun or a flake entry to park an owned failure.
