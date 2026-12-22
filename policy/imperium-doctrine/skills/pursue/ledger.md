# Decision ledger and question queue

Role: root. Lane: core. Load when: the owner answers a question during a pursued goal, a brief or recovery needs the owner's recorded decisions, or an open question should be raised at a check-in.

The ledger (`doctrine-ledger/1`) records the owner's decisions append-only. The question queue keeps an open question from repeating every turn.

## Ledger entry

`{ id, date, kind, topic, rule, quote, quoteVerbatim, source, supersedes }`, one JSON object per line.
Entries can include typed policy or reference an override key, as appropriate.

- An owner answer has `kind: owner` and `quoteVerbatim: true`; its `quote` is the owner's exact text, whitespace included, and root never edits it. `pursue answer <id> "<text>"` writes it with today's date.
- A correction is a new entry whose `supersedes` names the old id; the old entry stays. `kind: root` marks a root decision.
- `pursue ledger list --brief <topic>` prints actionable entries for a brief or recovery checkpoint, excluding inactive and superseded rows.
- An owner decision that a Doctrine override key already encodes is not restated here: the entry points at the key, and the value is read from the overrides file when used.

## Opt-in historical import

Use a private local UTF-8 JSON file of at most 128 KiB.

| Host | Command |
| --- | --- |
| Codex, Claude Code, Antigravity and generic packages | `node scripts/pursue-ledger.mjs seed --data-dir <absolute path> --file <absolute path>` |
| Claude Code or a source checkout with existing Pursue state | `node scripts/pursue.mjs ledger seed --file <absolute path>` |

Use native absolute local paths. Pass the same state directory you use with Pursue check-in
as `--data-dir`. The portable command requires this argument explicitly and writes to
`pursue/ledger.jsonl` inside that directory. The Claude command uses its existing state resolution.

The accepted envelope is
`{ "schema": "doctrine-ledger-seed/1", "mode": "historical", "entries": [...] }`.
Supply each historical ID from `D-OWN-001` through `D-OWN-016` exactly once, in any order.
Each row is an owner entry with a UTC calendar date, a boolean `quoteVerbatim`,
`supersedes: null`, and `active: false`. Override records use an `override` string naming
the existing key. Policy records use their typed `policy` fields. Prose-only records omit both.
The security-boundary row has `scope: "security-boundary"` and the one-element
`overrides: ["D-OWN-007"]` array.

The CLI validates the entire batch and checks all IDs before appending. An identical existing
entry is skipped. A conflicting row rejects the batch. A repeat of the same import adds zero
entries without rewriting the ledger. Import output contains counts or bounded diagnostics.
Keep the source file and raw `pursue ledger list` output private. Repository replays use synthetic
records.

Historical rows are audit records. They are omitted from brief context, have no supersession or
pool-policy effect, and leave the local override file untouched.

## Question queue

Question: `{ id, askedAt, text, blocks, state, surfacedCount }`.

1. `pursue question add --id <id> --text "<text>" [--blocks <node ids>]` queues it (`queued`).
2. The next `pursue question checkin` surfaces it once (`surfaced`, count 1). Later check-ins print nothing for it.
3. A check-in given `--blocked <id>` (work is blocked on that question) surfaces it once more (`blocking`, count 2). A further blocked event for it prints nothing; a blocked event for an unknown id is an error.
4. `pursue answer` appends the ledger entry and marks it `answered`. An answered question is never surfaced again.
   If the append succeeds and the queue update fails, rerun the answer with the same text to
   finish marking the question while preserving the original entry and date.

Raise a question to the owner only when a check-in prints it. Do not ask it again in other turns.

## Safety

The queue and ledger only record and report. Nothing here approves, merges or answers a permission prompt for the user, and a malformed queue or ledger is an error, never an assumed answer.

Ledger and queue mutations share the `pursue/.ledger.lock` directory. If a terminated process
leaves it behind, wait for any running writer and verify no mutation is in progress before
removing the empty lock directory and retrying.
