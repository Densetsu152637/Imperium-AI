# WT-02: The Worktrees panel: see, open, sync, merge and remove worktrees

Persona: developer cleaning up after parallel sessions.
Goal: see every worktree of the repositories the environments use, who made them, how far they are from their base, and safely sync, merge or remove them.
Entry state: a repository with the main checkout and 3 worktrees: one made by a session (clean), one by a writer subagent with uncommitted changes, one made by hand.
Preconditions: F-DEV; WT-01 step 8 creates such worktrees.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open | Panel "Worktrees" | Table grouped per repository (main checkout first) with columns Worktree, "Made by" (Main checkout, Session <id>, Writer <task> (session <id>), "Not made by Imperium"), "Base line" (e.g. "2 ahead, 1 behind", "level", "main checkout"), State ("Uncommitted" or "Clean"), Size ("at least ..." when capped); "Listing worktrees..." while loading; "Refresh" button |
| 2 | Empty / offline | No repos / not connected | "No worktrees - Worktrees of the git repositories your environments use appear here." / "Not connected - Worktrees appear once imperium-core is connected." |
| 3 | Open | Row action "Open" | Opens the folder in the session or file manager |
| 4 | Sync | "Sync..." -> dialog "Sync worktree" ("Bring <branch> up to date") | "Working out what would change..." then preview (new commits, conflicts); buttons Sync and Cancel |
| 5 | Merge | "Merge..." | Dialog as SES-08 step 5 |
| 6 | Remove | "Remove..." -> "Remove worktree" ("Remove <branch>") | Safe row: confirm Remove; risky row (uncommitted or unmerged work): the dialog says what would be lost and offers "Remove anyway"; disabled rows show why in a tooltip (e.g. in use by a running session) |
| 7 | Verify disk | Check the folder | Removed worktree folder is gone; the branch is kept or removed per dialog text |

Success criteria

- No work is lost without an explicit "Remove anyway"; list refreshes after each action and after reload matches `git worktree list`.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Very large worktree | Size shows "at least ..." and does not block the list |
| 4 | Conflicts | Dialog lists them; Sync disabled or leaves a merge state (record) |
| 6 | Worktree in use by a session | Remove disabled with the reason |
| 6 | git error | Notice with the git message; row unchanged |
| 6 | Main checkout | No Remove or Merge action |
| 1 | Repo outside any environment | Not listed |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1 | Table with headers; row actions in a labelled group "Actions" | cell values read with headers | State "Uncommitted" has text | after an action focus returns to the row's button |
| 6 | Dialog focus trap; Esc cancels | dialog title read | "Remove anyway" distinct (danger) | initial focus Cancel (verify) |

Variants

- 560px: table scrolls inside its container; light/dark.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/shell-1: in a browser preview (method B) the panel shows "Open the Imperium desktop app to do this: Imperium Core accepts it only from the app on this computer, not from a browser page." instead of the raw permission text (F-14, S-01).
- 2026-12-22 UIX/5: a worktree's name gives its path, and a repository's short name its full one, in a tooltip on hover, keyboard focus or a tap (no native title). A row says under its name why Sync, Merge or Remove cannot run, one line per action ("Sync: Nothing new on the base line."); the three stay focusable and keep the same reason in their tooltip. While the list refreshes, Refresh stays in place with "Refreshing…" beside it; Remove and Sync say what they are doing while they work. Not yet walked.
- 2026-12-22 UIX/5/walk-fix-r1: the reasons are on a row of their own under the worktree's, as wide as the table (in the name's column they wrapped to a word or two and a row grew to about 240 px). Under 30 rem the table is the worktree and its actions; who made it, its base line, state and size are one line under the name, and Open, Sync, Merge and Remove stay inside the panel. Walked in chromium at 1440 px.
