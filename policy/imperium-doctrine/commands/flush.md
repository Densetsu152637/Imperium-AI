---
description: Write a context ledger so the next /compact keeps what matters and drops finished work
argument-hint: "[tasks to keep or drop]"
---

Flush context: write a ledger of the current session, then the user compacts.

Write the ledger to `${CLAUDE_PLUGIN_DATA}/context/${CLAUDE_SESSION_ID}.md` (create the folder if needed; overwrite any earlier ledger). Fallbacks if a variable arrives as literal `${...}` text: when only the session id is unresolved, write `context/latest.md` under the data folder, and if you know this session's id from elsewhere (for example the report inbox path) put it in the ledger as `Session: <id>`; when the data folder is unresolved too, use `~/.claude/plugins/data/doctrine-imperium-doctrine` (the folder the hooks use when `CLAUDE_PLUGIN_DATA` is unset) in its place. Tell the user the path you wrote. Start the ledger with a first line giving the current date and time. The compaction hook reads the session's own file, else `context/latest.md` only if modified in the last hour and naming this session's id, so a concurrent session's fallback is never used; a subagent's compaction gets the generic focus text only, never root's ledger.

Task notes from the user (may be empty; tasks to keep or drop): $ARGUMENTS

The ledger holds, in this order:

1. **Standing user instructions and constraints**, verbatim. First, so that truncation never cuts them.
2. **Live tasks.** For each: id, goal, state, locators (branches, SHAs, PR URLs, agent ids, file paths), open decisions and findings. Keep what a fresh reader needs to continue without the earlier messages.
3. **Finished tasks.** One line each: id, outcome, locator. No logs, diffs or reports; leaf results stay in the report inbox `${CLAUDE_PLUGIN_DATA}/inbox/${CLAUDE_SESSION_ID}/`, so name it once instead of copying them. Last, so that truncation drops them first.

Task state beyond this session lives in the work ledger (`node ${CLAUDE_PLUGIN_ROOT}/scripts/ledger.mjs board`); name it once in the ledger instead of copying every item, and make sure root has updated it first.

Honour the user's notes: a task they name to drop goes in finished (or out if they say so); one they name to keep stays live. Keep the whole ledger under about 1,500 characters; the compaction hook includes it in the summary instructions up to about 2,000.

Then tell the user to run `/compact` now (manual compaction is theirs to start), and that the Doctrine PreCompact hook will supply the ledger as the focus, so no instructions need typing after it.
