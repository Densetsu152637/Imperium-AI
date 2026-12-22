# User journey template

Role: shared. Lane: core. Load when: writing or updating a user journey under [user journeys](../skills/user-journeys/SKILL.md).

Copy to `docs/journeys/<area>/<journey>.md`; add a row to `docs/journeys/README.md` (id, persona, goal, area, status, last walked revision).

```text
# <id>: <journey title>

Persona: who, with what knowledge, device and assistive tech.
Goal: the outcome the persona wants, in one sentence.
Entry state: screen or command the walker starts from; data, account, permissions, settings.
Preconditions: what must be true, and how to set it up (fixture, seed, build).
Replaces: old ids, if renamed or split.

Steps
| # | Intent | Action | Expected visible result |
| 1 | what the user wants now | the exact click, key, tap or command | what appears, in checkable words |

Success criteria
- observable end states, including after reload or reopening.

Edge and error branches
| Step | Condition (empty, loading, failure, permission denied, offline, invalid, cancel) | Expected result and recovery |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |

Variants
- Viewports and sizes: narrowest and widest (terminal: columns and rows; mobile: orientation).
- Themes and modes: light, dark, high contrast or forced colours, reduced motion, text scale.

What changed
- <date> <change id>: steps changed, why, what a walker should re-check.
```
