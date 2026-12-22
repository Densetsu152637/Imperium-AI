# Migration plan

Role: shared. Lane: core. Load when: planning a codemod or migration at scale under [migrations](../skills/operations/migrations.md).

```text
Change: old form -> new form; reason; design record, if any:
Scope: repositories, packages and paths in and out of scope:
Script: codemod or command, its path in the change, and the residue it cannot handle:
Preserved behavior: existing tests, added characterization tests:
Batches: id; disjoint path list; worktree; owner; status:
Parity per batch: tests, build and type checks, API or golden-output diff:
Completion search: command for the old form; expected zero, or listed exceptions with reasons:
External consumers: shims kept, removal condition and owner:
Rollback: per-batch revert commit or procedure:
```
