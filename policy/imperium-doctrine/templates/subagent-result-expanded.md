# Expanded result fields

Role: shared. Lane: core. Load when: a return needs the expanded result fields.

Extends the [compact result](subagent-result.md#compact-schema); selection is governed by coordination (skill `doctrine:dispatch`). The closing `json` block stays exactly as in the compact result and matches [the schema](subagent-result.schema.json); expanded content goes in the file the block's `details` field names (or in the assigned record, linked from `paths`), never in the block, so the prose stays within the compact cap.

Add to the details file:

```text
Base/input revision; patch/artifact and evidence/log paths:
Interface impacts and integration order:
Peer exchanges (with whom, what was shared or agreed); agreements awaiting root's decision:
Assumptions, unresolved disagreements, coverage limits:
Failed approaches; retry count:
Requested root decision:
Local usage, if required:
```

Reusable failure candidates go in the block's `lessons` array (at most 5), not in the prose.
