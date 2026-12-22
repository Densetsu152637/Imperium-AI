# Worker policy guard

Role: root. Lane: claude. Load when opting in to worker admission checks or diagnosing a denial.

Pursue policy is off by default. The owner can set `DOCTRINE_PURSUE_POLICY=1` in the environment
inherited by the Claude hook process. Use the same Doctrine data directory as the [ledger](ledger.md)
and [writer cap](../../hooks/owner-overrides.md). Keep the state directory and its parent path under
owner or host control. Workers whose calls are checked must have no write access to the evidence,
ledger or activation environment.

The guard checks Claude `Agent` and `Task` calls and Imperium `start_session` and `send_message`
calls. Native `SendMessage` keeps the existing writer-cap handling. P7 and writer admission
share one PreToolUse command. A P7 denial leaves writer reservations untouched. A passing check
is silent unless the usage rule has a warning. Claude's own permissions still decide whether
the call may execute.

## Active rules

Use typed owner entries in `pursue/ledger.jsonl`. Corrections supersede earlier entries. The scopes
`all`, `feature`, `maintenance` and `security-boundary` and scoped overrides have the same
semantics as in the [pool keeper](pool-keeper.md). Historical records and free-form answers have
no admission effect. Resolve invalid or conflicting applicable claims before retrying.

| Rule | Ledger policy and behavior |
| --- | --- |
| D-OWN-002 | `implementers_per_repo` uses the existing [owner override and registry](../../hooks/owner-overrides.md). |
| D-OWN-004 | `usage.claudeImplementerMaxPct` is the active percentage limit for a new Claude implementer. A fresh reading at or above the limit denies. A new Claude implementer with no applicable limit recorded is denied. |
| D-OWN-005 | `local.environment` is the required Imperium environment ID. `local.requireLocks` lists the required lock IDs. Both GPU and VRAM leases must be held by the current Claude session, along with any additional listed resources. An Imperium call with either claim missing is denied. |
| model-pin | `dispatch.model.<task-id>` is the exact model for the specified task. The guard verifies the invocation's observed model. A pinned `Agent`, `Task` or Imperium start must also pass that model as its selector; `send_message` has no selector and is judged by the observed model. |
| D-OWN-012 | The ledger must be readable. Malformed calls, unreadable evidence, and unresolved applicable rules deny with a remedy. An explicit `guards.failClosed` claim may be true. |

## Private observations

These examples illustrate the file formats. They have not been run. Supply UTF-8 JSON, with UTC
epoch milliseconds for times. Replace complete files atomically if an operator or host updates them
while Claude is running.

For the account running Claude, an owner may maintain `pursue/policy/claude-usage.json`.

```json
{"schema":"doctrine-pursue-usage/1","observedAt":1797883200000,"percent":84}
```

A missing file warns. At exactly six hours the active limit still applies. An older reading of
80% or more denies a new Claude implementer. An older reading below 80% warns. A malformed,
unreadable or future-dated reading denies and names the file to repair.

An Imperium call or a decision that needs task identity or scope uses
`pursue/policy/<Claude-session-id>/<tool-use-id>.json`. Publish the observation before the hook
evaluates the exact call. A host integration can write it when it knows the invocation IDs and
has verified the current assignment and target against the owner's decisions. An owner who has
those IDs before evaluation can supply the same file directly.

```json
{
  "schema":"doctrine-pursue-dispatch/1",
  "session":"claude-session",
  "toolUseId":"toolu_current-call",
  "tool":"mcp__imperium__send_message",
  "observedAt":1797883200000,
  "expiresAt":1797883260000,
  "task":"EXAMPLE-7",
  "class":"maintenance",
  "security":false,
  "model":"exact-model-id",
  "target":{"session":"imperium-target-session","environment":"imperium-environment-id"}
}
```

Use `target.session: null` for Imperium start and pass the observed environment ID explicitly in
the tool arguments. For sends, verify the existing target session's effective environment and model.
Omit `target` for native Claude calls. The record expires at `expiresAt`, which must be within two
minutes of `observedAt`. Task labels, claimed leases or claimed environment in a prompt have no
evidence value. Agent and Task calls that encounter a model pin need the exact current task
binding even when that binding proves the pin applies to a different task.

For Imperium calls, set `DOCTRINE_PURSUE_HARDWARE_ROOT` to the absolute root of the trusted Hardware
Lock v2 records. The hook reads the same `v2/leases` tree used by
[Pursue check-in](check-in.md). A future or stale heartbeat, reservation, or lease belonging to a
different session cannot satisfy D-OWN-005.

The pack has no live producer for account readings or invocation observations. Claude's hook
event supplies the invocation IDs, but it supplies no authoritative task metadata or existing
Imperium target environment. A plain Claude install without an owner or host that can supply
current invocation evidence will deny the affected calls when the guard is enabled.
