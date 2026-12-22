# Decision ledger and question queue

Role: root. Lane: core. Load when: the owner answers a question during a pursued goal, a brief or recovery needs the owner's recorded decisions, or an open question should be raised at a check-in.

The ledger (`doctrine-ledger/1`) records the owner's decisions append-only. The question queue keeps an open question from repeating every turn.

## Ledger entry

`{ id, date, kind, topic, rule, quote, quoteVerbatim, source, supersedes }`, one JSON object per line.

- An owner answer has `kind: owner` and `quoteVerbatim: true`; its `quote` is the owner's exact text, whitespace included, and root never edits it. `pursue answer <id> "<text>"` writes it with today's date.
- A correction is a new entry whose `supersedes` names the old id; the old entry stays. `kind: root` marks a root decision.
- `pursue ledger list --brief <topic>` prints the entries a brief or recovery checkpoint must carry for a topic, skipping superseded ones.
- An owner decision that a Doctrine override key already encodes is not restated here: the entry points at the key, and the value is read from the overrides file when used.

## Question queue

Question: `{ id, askedAt, text, blocks, state, surfacedCount }`.

1. `pursue question add --id <id> --text "<text>" [--blocks <node ids>]` queues it (`queued`).
2. The next `pursue question checkin` surfaces it once (`surfaced`, count 1). Later check-ins print nothing for it.
3. A check-in given `--blocked <id>` (work is blocked on that question) surfaces it once more (`blocking`, count 2). A further blocked event for it prints nothing; a blocked event for an unknown id is an error.
4. `pursue answer` appends the ledger entry and marks it `answered`; an answered question is never surfaced again.

Raise a question to the owner only when a check-in prints it. Do not ask it again in other turns.

## Safety

The queue and ledger only record and report. Nothing here approves, merges or answers a permission prompt for the user, and a malformed queue or ledger is an error, never an assumed answer.
