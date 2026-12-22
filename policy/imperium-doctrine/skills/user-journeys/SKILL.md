---
name: user-journeys
description: "Use when implementing or tweaking any user interface (web, desktop, mobile, TUI): update the affected journeys, then walk them."
---

# User journeys

Role: shared. Lane: core. Load when: implementing, changing or reviewing any user interface in any project (web, desktop, mobile, terminal UI), or walking journeys to review UX.

A user journey is a written, step-by-step path a persona takes through the interface to reach a goal. Journeys are the project's memory of how the UI is meant to feel to use: they let a model or navigator agent walk the real UI step by step and judge whether the UX needs improving. They complement [UI design](../coding/ui-design.md) (how it should look and behave) and [browser verification](../browser-verification/SKILL.md) (running journeys against a build). Walk and review procedure: [walk-through](walkthrough.md). Template: [user journey](../../templates/user-journey.md).

## When a journey is required

- Any UI implementation or tweak: a new view, flow, control, label, state, layout, theme or navigation change. The implementer writes or updates the affected journeys in the same change, so the diff shows UI code and journeys together.
- A pure restyle or copy tweak still updates the journeys it touches: a "What changed" note, and the expected results that moved.
- No UI impact (logic behind an unchanged interface) needs none; say so in the report.
- A UI change without updated journeys is a review finding for the critic and for review gates.

## Where journeys live

- In the project, in `docs/journeys/<area>/<journey>.md`, one journey per file, with an index at `docs/journeys/README.md`: one row per journey (id, persona, goal, area, status, last walked revision). A project that already has a journeys or user-flows location keeps it.
- Ids are stable (`<area>-<nn>-<slug>`); a renamed or split journey keeps its old id in a "Replaces" line. Never delete a journey whose flow still exists.
- Keep each file under the size limits (one journey, about 100 lines); split a long flow into linked journeys, not longer files.

## Writing a journey

Follow the [template](../../templates/user-journey.md). The rules that keep a journey walkable:

- One persona, one goal, one entry state with named preconditions (account, data, permissions, device), so the walker can reproduce the start.
- Numbered steps, each with the user's intent, the action (click, key, gesture, command) and the expected visible result in words a walker can check against the screen or accessibility tree. No step says "works" or "as expected".
- Success criteria are observable end states, including state after reload or reopening.
- Edge and error branches by step: empty, loading, failure, permission denied, offline, invalid input, cancel and retry.
- Accessibility per step: keyboard only, screen-reader announcement, contrast, focus position.
- Viewport and theme variants named (narrowest and widest width, light and dark, text scale; for TUI the terminal sizes and colour support; for mobile orientation and device class).
- UI tweaks add a dated "What changed" entry: what moved, which steps changed and why; do not rewrite history in the steps.

## Implementer duties

1. Before coding, find the journeys the change touches through the index; if none exist for the flow, write them from the current behaviour first.
2. Change the journeys in the same commit as the UI code. Steps, expected results and branches match the final UI, not the plan.
3. Where a tool can run them (browser, emulator, terminal harness), walk the changed journeys once and record the revision in the index. Otherwise report the walk as not done.
4. Report journey paths changed, or the no-UI-impact reason.

## Integration

Critic review, review gates and root's UI acceptance check that the diff updates journeys; missing or stale journeys are a finding, and a walk-through verdict ([walk-through](walkthrough.md#record-and-report)) is evidence for acceptance of UI work.
