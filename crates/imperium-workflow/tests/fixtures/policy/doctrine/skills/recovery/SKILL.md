---
name: recovery
description: Root checkpoints and recovery after compaction, plus stalled or failed leaves.
---

# Root context recovery

Role: root. Load when: writing the first checkpoint, before a handoff, and on recovery.

## Context recovery

- Root writes a checkpoint once goals are set.

## Stalls and recovery

- A child reports missing inputs with cause, evidence and next action ([budgets](${CLAUDE_PLUGIN_ROOT}/workflows/root-dispatch.md#agent-pool)).
