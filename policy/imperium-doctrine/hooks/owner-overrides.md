# Owner override hooks

The optional [owner overrides](../guides/owner-overrides.md) add two controls. Intake denies root code edits even after the intake marker is set. The Claude writer-cap hook uses a shared SQLite registry in the Doctrine plugin data directory, with Node 24 as used by CI. Admission checks and reservations run in one transaction so concurrent hook processes see the same cap. Read-only profiles and Imperium sessions with `read_only: true` occupy no writer slot.

Claude's SubagentStart event carries an agent ID and profile but no brief, so Agent and Task reserve capacity before dispatch. SubagentStart binds that reservation to the agent. One unresolved dispatch of the same profile per parent keeps that binding unambiguous. A confirmed permission denial releases the corresponding pending reservation. Ambiguous tool errors leave capacity occupied because the writer may have started before the error. An accepted SubagentStop releases the live slot. Resuming a known writer through SendMessage or Imperium's send_message reuses its existing slot or requests one if the writer stopped. While a resume is unconfirmed, only the same tool call may retry. Stopped writer IDs remain available for future resumes.

## Release an Imperium writer reservation

When a write-enabled Imperium assignment finishes, or before moving it to a hosted writer, request a stop and verify in the host that running work has ended and the queue is empty. The stop acknowledgement can precede quiescence. Release the slot only after this verification. If the session is unavailable or still draining, retain the slot and report the blocked handoff.

## List and release reservations

Run the following from the installed Claude plugin root using the same plugin data directory as the hook. If the hook uses a custom data directory, set DOCTRINE_DATA_DIR to the same path before running these commands.

```text
node scripts/hooks/writer-cap.mjs list
node scripts/hooks/writer-cap.mjs release-verified-stopped <parent> <call>
```

Use the second command with the exact parent and call shown by the first. Release requires verified cancellation before execution or verified termination of the writer and its in-flight work. If the host is offline, release only when independent evidence confirms that work has terminated and cannot start again. The command preserves a known writer's identity for future resumes.
