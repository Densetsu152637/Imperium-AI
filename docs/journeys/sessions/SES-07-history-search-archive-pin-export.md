# SES-07: Session history: list, sort, rename, pin, archive, search, export, delete

Persona: user with dozens of sessions across environments who needs to find, tidy and keep them.
Goal: find an old session by what was said, organise the list, archive and restore, export a transcript, and delete one for good.
Entry state: at least 6 sessions across 2 environments, one archived, one waiting for approval, one merged; text such as "retry budget" appears in one transcript.
Preconditions: fixture F-DEV with seeded sessions (e2e fake daemon has `fakeSessions`; or run a few real turns).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Read the list | Projects panel | One project per environment (Home first, then pinned), its sessions nested under it; sessions with no environment under "Unsorted"; select "Sort sessions" offers "Recent" and "By status" and orders the sessions inside each project; the chevron "Sessions in <name>" folds a project and the choice survives a restart; the open session's row carries an accent wash, a 2 px accent bar at its left edge and a heavier title, and under the pointer the wash gives way to the selected layer; a project's row shows its folders, and a session's row its status, place, model and cost, and worktrees, in a tooltip on hover or keyboard focus |
| 2 | Open the row menu | Row button "More for <title>", visible at rest (dimmed) at the row's right end beside the time, full under the pointer or with focus | Menu: Rename, Pin/Unpin, Archive/Unarchive, Export as Markdown, Export as JSON, Delete session |
| 3 | Rename in place | Menu -> Rename (or double-click the title), type, Enter | Field "Session title" edits; Enter keeps; Esc/Escape keeps the old title; a persistent agent's session cannot be renamed by double-click |
| 4 | Pin | Menu -> Pin | Row gets a "Pinned" marker and moves to the pinned area; Unpin reverses |
| 5 | Archive | Menu -> Archive | Row moves to the collapsed "Archived" group at the bottom (list "Archived sessions"); opening it shows "This session is archived: it is not running and keeps its history. Unarchive it to continue." with an Unarchive button; composer hidden |
| 6 | Search | Type in the search box (aria "Search sessions") above the list: "retry budget" | After a short delay "Searching..." then rows per match with excerpts and matched words marked; archived hits are flagged "Archived"; "Clear search" button resets |
| 7 | Open a hit | Click a result | The session opens scrolled to the matching event |
| 8 | Export | Menu -> Export as Markdown / JSON | A file/save dialog or download; file contains the transcript; a notice says where it went |
| 9 | Delete | Menu -> Delete session | Dialog "Delete session" explaining what is erased, buttons Cancel and "Delete session"; after confirming the session is gone from the list and search |
| 10 | Palette actions | Ctrl+K: "Archive session", "Pin session", "Compact conversation", "Next session"/"Previous session" (Ctrl+PageDown/PageUp) | Same effects as the menu; next/previous skip archived sessions |

Success criteria

- After reload: order, pins, titles and archive state persist; deleted sessions do not return; search finds only live (and flagged archived) sessions.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 6 | No matches | Empty state "No session mentions that" |
| 6 | Search backend fails | Notice titled "Search failed" with the reason; list returns on Clear |
| 6 | Scope | Search covers every session, whichever project is selected |
| 3 | Empty title | Reverts to the previous/auto title |
| 5 | Session is running | Archiving stops it or is refused with a message (record which) |
| 9 | Session has worktrees/PR | Dialog warns what else is removed (worktree files); Cancel keeps all |
| 9 | Delete fails | Danger toast; row stays |
| 1 | No sessions | Each project says "No sessions"; below the list, empty state "No sessions yet" with the button "Start a session" (while disconnected: "Imperium Core is not connected. Reconnect from the bar at the top of the window.", no button) |
| 1 | Daemon auto-archive (`sessions.auto_archive_after_days`, SET-15) | Idle sessions appear under Archived without user action |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 2 | Row menu opens with Enter on the "More for" button; arrows; Esc | Each item announced; Pinned marker has aria-label "Pinned" | status badge text 4.5:1, not colour-only | returns to the button |
| 3 | Enter/Esc commit/cancel | "Session title" edit | n/a | field then back to row |
| 6 | Typing then Tab to results | Results list "Search results"; excerpt text read with marks | highlight not colour-only | stays in input until Down/Tab |
| 9 | Dialog traps focus; Esc cancels | Dialog title "Delete session" | danger button 4.5:1 | initial focus on Cancel (verify) |

Variants

- Sheet mode at 560px (Projects in a sheet); light/dark; 200% scale.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/shell-1: the empty Sessions list offers "Start a session" instead of describing the "+" (F-22, F-12).
- UX-PROJECTS: sessions are listed under their project in one Projects panel; search covers every session.
- 2026-12-22 UIX/3: step 1: the selected row is wash, bar and weight, and a project's folders are in a tooltip (no native title); step 2: the row's "More for" button is visible at rest and no longer takes the place of the time, the pin mark or the count.
- 2026-12-22 UIX/3/fix-r1: step 1: a session row's details (status, place, model and cost, worktrees) are in the shared tooltip, reached by keyboard focus too, not a native title.
- 2026-12-22 UIX/3/walk-fix-r1: step 1: in a rail narrower than 16 rem a session's row drops its time and gives the room to the title (at 860 px the titles read "Wri…"); the time is the tooltip's last line ("Last active: …"). Walked at 860 px in chromium.
