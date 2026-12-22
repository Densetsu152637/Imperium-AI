# Pursue mechanics

Role: shared. Lane: claude. Mechanics of pursued goals (the root-only `skills/pursue/` contracts) in Claude Code: the `scripts/pursue.mjs` CLI, its data paths and the `pursue-ci.mjs` hook, listed in [the hooks README](README.md).

## CLI

`node ${CLAUDE_PLUGIN_ROOT}/scripts/pursue.mjs <command>`. Exit 0 means done or success, 1 not done, refused or partly unknown, 2 a usage or input error (printed as `error: ...`).

| Command | Effect |
| --- | --- |
| `goal init --id <id> --text "<text>" [--file <path>]` | Writes a goal file with no checks (refuses to overwrite) |
| `goal check <id>` or `goal check --file <path>` `[--cwd <dir>]` | Runs every check in order, prints `true` or `false` per check with its reason and time, then `done` or `not done: <ids>`; records the run |
| `goal status <id>` or `--file <path>` | Prints the last recorded run and whether the goal file changed since |
| `goal close <id>` or `--file <path>` | Closes only when the last run said `done` and the file hash is unchanged; else prints `refused: <reason>` |
| `sig add --id <id> --repo <owner/name> --pr <n> [--label "<text>"]` with `--test <name> --file-line <path:line>` or `--log-pattern "<line>"` | Appends a live signature stamped `checked` now; the label defaults to `waits on #<n>` |
| `sig match [--file <log>]` | Prints the log (stdin without `--file`) as the hook would show it |
| `sig expire [--states <json>]` | Re-checks every live entry: a merged or closed PR expires it, an open one renews its `checked` time, an unreadable state marks it `unreadable` (exit 1). PR states come from `gh pr view <n> -R <repo> --json state` (the user's existing `gh` login, 30 s timeout), or from a file mapping `"<repo>#<pr>"` to a state |
| `question add --id <id> --text "<text>" [--blocks <node ids>]` | Queues a question (refuses a duplicate id) |
| `question checkin [--blocked <id,id>]` | One check-in: prints each queued question once, and a surfaced one again only when `--blocked` names it; an unknown blocked id exits 2 |
| `question list` | One line per question with its state and surfaced count |
| `answer <id> "<text>"` (or `--text <text>`) | Appends the owner's text verbatim, with today's date (UTC), to the ledger and marks the question answered |
| `ledger list [--brief <topic>]` | Prints ledger entries as JSON lines; `--brief` keeps one topic and drops superseded entries |
| `sig list` | One line per signature, with whether it hides now or why it is shown |

Check commands run through the system shell (`cmd.exe` on Windows, `/bin/sh` elsewhere) in `--cwd` or the current folder. At its timeout the whole process tree is killed (`taskkill /T /F` on Windows, the process group elsewhere). The first 64 KiB of stdout are judged.

## Data

Under `${CLAUDE_PLUGIN_DATA}/pursue/` (never committed):

- `goals/<id>/goal.md`: the goal file, unless `--file` names one in a repository. `goals/<id>/last-check.json` holds the last run (time, file, hash, verdict, per-check results); `goals/<id>/closed.json` marks a closed goal.
- `ledger.jsonl`: the append-only decision ledger (contract in `skills/pursue/ledger.md`); `questions.json`: the question queue, rewritten atomically.
- `signatures.jsonl`: the register, one entry per line, rewritten atomically by `sig add` and `sig expire`.
- `ci-output/<session_id>/<timestamp>-<tool_use_id>.txt`: unfiltered command output for each response the hook changed.

## CI classification hook

`pursue-ci.mjs` runs on PostToolUse for `Bash` and `PowerShell`, for root only: a subagent's input (non-empty `agent_id`) is skipped, and so is any command other than a CI job log fetch (`gh run view ... --log` or `--log-failed`, or `gh api .../logs`). It reads the register and applies the signature rules to stdout and stderr (`scripts/pursue/classify.mjs`). A live entry hides only when it was checked within the last 24 hours (`STALE_AFTER_HOURS`) and is not marked `unreadable`. When something matches, it returns `hookSpecificOutput.updatedToolOutput`: the original response with each matched failure replaced by its `classified:` line, a whole block only when the block holds nothing else (or a `re-check:` line above the text for an entry that may not hide). stdout then ends with `[pursue: <n> failure(s) classified (<ids>); unfiltered output: <path>]`. The result is then trimmed under the `trimChars` option, as `output-trim.mjs` would trim it.

- `output-trim.mjs` skips a response that this hook classifies, so the two never both rewrite one response. Both hooks read the same register; if it changes between their reads, the worst case is raw or trimmed raw output, never a hidden failure.
- No register, an empty one or no match: no output. A malformed or unreadable register, an invalid entry, an unexpected `tool_response` shape or any exception: no output, so the model sees the raw failure (fail open toward the model). A save error shows the raw output, trimmed. Under `DOCTRINE_HOOK_TRACE=1` the reason goes to the trace file.
- The hook only changes what the model sees. It never denies, blocks, asks or emits a permission decision.

## Tests

`node tests/pursue/index.js` runs the scripted replays; `node tests/pursue/index.js <case>...` runs the named ones (`question-once`, `question-blocked`, `answer-verbatim`, `question-invalid`, `goal-partial`, `goal-done`, `goal-timeout`, `goal-invalid`, `sig-classify`, `sig-classify-long`, `sig-expire`, `sig-shared-block`, `sig-scope`, `sig-stale`, `sig-error`, `sig-near-miss`). Fixtures are under `tests/pursue/replay/`.
