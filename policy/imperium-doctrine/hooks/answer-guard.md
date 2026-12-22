# Answer guard

Role: root. Lane: claude. Load when: changing `scripts/hooks/answer-guard.mjs` or enabling a shepherd that answers a local session's permission requests.

PreToolUse on `mcp__imperium__respond_permission` and `mcp__imperium__answer_questions`, for subagents only; root is never affected. Rule `root-answers`:

- `answer_questions` from a subagent is denied.
- `respond_permission` with `deny` passes. `allow_for_session` is denied, because it widens the grant past one request.
- `allow` passes only when `fetchPending(session_id, request_id)` returns the daemon's own record of that request (never model-supplied text), the request id and session match the tool input, the folder set from that record passes `validateFolders`, and [`scripts/shepherd/classify.mjs`](../scripts/shepherd/classify.mjs) returns `confined`: a plain file read, list, write or copy whose every path resolves, links and short names followed, inside the session's environment folders (owner scope OD6).
- Anything else, including any error and unreadable input, is denied (fails closed).

No daemon source exists yet: Imperium's pending request carries no structured arguments, so the default `fetchPending` returns null and every subagent `allow` is denied. The `shepherd-local` workflow is therefore escalate-only until Imperium exposes the arguments and a real source is wired in. Tests: `tests/hooks/answer-guard.test.mjs`.
