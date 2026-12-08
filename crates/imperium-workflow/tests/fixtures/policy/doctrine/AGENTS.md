# Agent instructions

Every agent loads this file; keep it to what both roles need.

## Scope and policy ownership

- **Root** is the top-level conversation agent and the only coordinator. At intake load the [root workflow](workflows/AGENTS.root.md); its [owner index](workflows/AGENTS.root.md#owner-index) covers everything else.
- **Leaf** is every dispatched agent. Load the [leaf entrance](workflows/AGENTS.leaf.md) and only the owners its brief names or its own work triggers, opening the [leaf index](workflows/AGENTS.leaf.md#leaf-index) only when its work triggers an owner.

## Context and discovery

- Load up front only what your role entrance and brief require. When work needs a task this workflow covers, open your role's index and load the matching owner section before acting.
