# Check-in snapshots

Role: root. Lane: core. Load when collecting or reading evidence for a pursued goal.

Run `node scripts/pursue-checkin.mjs collect --session <id> --data-dir <absolute path>` in the
foreground. Then run `node scripts/pursue-checkin.mjs report --session <id> --data-dir <absolute path>`.
Both commands need the same session and state directory. Use `--help` for the full CLI syntax.
A report opens the saved snapshot and shows the age of each source. Its header marks snapshots
older than 120 seconds as stale. Set a different display threshold with `report --max-age-sec`.

| Optional collector input | Observations |
| --- | --- |
| `--goal <id>` and optional `--goal-file <absolute path>` | The persisted goal check results and whether the goal file changed since they ran |
| `--repo <owner/name>` or `--github-json <absolute path>` | Open pull requests, their check status, and observed counts of queued and in-progress runs |
| `--claude-live-json <absolute path>` with `--claude-project <absolute path>` | Caller-confirmed active subagent IDs and their transcript times |
| `--imperium-json <absolute path>` | Session list metadata scoped by the caller |
| `--hardware-root <absolute path>` | Leases and live queue records for the exact session |
| `--pool-json <absolute path>` with `--goal <id>` | [Advisory worker pool offers](pool-keeper.md) from root facts, the pinned plan and owner decisions |
| `--backlog-json <absolute path>` with a GitHub queue source | [CI backlog proposals](ci-backlog.md) from verified run facts and active owner policy |

The collector also reads the session's report inbox for latest leaf verdict counts. Hardware Lock
uses its default home location when no root is supplied. Transcript metadata can be added when the
host publishes session-scoped transcripts. The file inputs are optional, and a missing, failed,
oversized or unsupported source appears as `unknown` with a fixed reason. Other sections still
render. A collection that commits a snapshot succeeds even when individual observations are
unknown. A report exits 1 when its snapshot cannot be loaded. Usage errors exit 2.

The silent-worker section uses a 20-minute threshold. `collect --silent-after-min` changes it.
Claude counts a worker only when a recent live list names it and its transcript was already old
when the list was observed. Without usable liveness evidence, old transcripts appear as candidates
in a separate section. Their modification times alone provide no running or completion state. An
Imperium session must be working and have a supplied last-turn time to count. An unavailable
liveness source makes the count partial or unknown. Leaf handbacks describe returned work.

## Offline inputs

Supply absolute paths to local JSON files. Use export files prepared for the session. The reported
observation time is the export's `observed_at` (UTC ISO timestamp or Unix milliseconds), falling
back to file modification time. Preserve the original export time when copying an older sample.

- GitHub needs `repo` in `owner/name` form. Each optional key holds the corresponding list output.
  `pulls` holds rows with `number`, `isDraft`, `mergeable` and `statusCheckRollup`.
  `queued` and `in_progress` hold rows with `databaseId` and `status`. The backlog section also accepts
  `createdAt`, `workflowDatabaseId`, `number` and `headSha` for queued rows. Supply complete arrays up
  to 50 records per query or mark a partial queue export with `queued_complete: false`.
  A queued list of 51 records is treated as a lower bound. Omitted lists are unknown.
  Per-job failure signature classification
  is unknown because pull request status alone cannot establish a match.
- A Claude live list needs the exact `session_id`, `observed_at` and `live_agent_ids`, an array
  of up to 50 unique agent IDs. Supply the time when the IDs were confirmed active. The list is
  usable for two minutes after that observation. An empty list confirms zero observed live
  subagents. A missing, invalid or stale list leaves Claude liveness unknown.
- Imperium accepts `sessions`, an array of session list rows with `session_id`, `status`, and
  optionally `archived`. If the export also supplies `last_turn_at` (UTC ISO timestamp or Unix
  milliseconds) and `pending_permission_count` (a nonnegative integer), those values are shown.
  An ordinary session list leaves these two observations unknown. Use counts only for permissions.

## Ownership

Only the foreground collector updates a snapshot. It serializes writers for the same session and
publishes by atomic rename. The report can read the last committed version during collection. The
snapshot contains bounded metadata such as IDs, counts, and times. Collection leaves goal checks
and the question queue untouched. The optional worker pool section gives advisory offers based on
fresh evidence. Root rechecks the evidence and retains responsibility for every assignment.

## Host mechanics (Claude lane)

See [check-in command and transcript input](../../hooks/pursue.md#check-in-snapshots) for host
path resolution, and for the current state of automatic check-ins.
