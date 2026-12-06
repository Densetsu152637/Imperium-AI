# Dependency-graph plan

Role: root. Load when: writing or restructuring a plan document.

Owns the dependency-graph plan document skeleton for [root implementation planning](SKILL.md#plan-document). Keep it concise; link related docs instead of copying them.

````markdown
# Plan: <topic>

Revision: <date or commit SHA> (last updated)
Goals: boolean goals, each with its verifying command or observation
Scope / non-goals:
Assumptions:
Relevant paths:
Related docs: links, with which wins on conflict

## Node table

Single authoritative store for status and edges; node bodies below do not repeat them.

| ID | Status | Depends on | Owner | Paths |
| -- | ------ | ---------- | ----- | ----- |
| N1 | pending | none | leaf / root | owned paths |
| N2 | pending | none | | |
| N3 | pending | N1, N2 | | |
| N4 | pending | N3 | | |

Status: `pending | in progress | done | blocked` (blocked with reason).

## Dependency graph

Derived from the node table. Ready set and critical path are a non-authoritative snapshot; recompute from the table at pickup.

```mermaid
graph TD
  N1 --> N3
  N2 --> N3
  N3 --> N4
```

Ready set: pending nodes whose dependencies are all done, within the request's goal nodes and ancestors
Critical path: longest dependency chain to the goals (by node count unless nodes carry estimates)

## Node N1: <name>
- Objective:
- Edge notes: what each dependency consumes (interface, artifact, decision)
- Acceptance checks: boolean goal; verifying command
- Outcome: commit SHA / evidence
- Handoff notes: decisions, gotchas, open questions

## Node N2: <name>
...
````
