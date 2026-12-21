# SHL-04: Panels, layout editing, detached windows, presets and project layouts

Persona: user arranging a workspace; mouse, with a keyboard-only pass.
Goal: show and hide panels, rearrange columns, pop a panel into its own window, export/import a layout, and keep a per-project layout.
Entry state: default layout (Files closed). Two environments, one with a repo layout file `.imperium/layout.json` (optional).
Preconditions: F-DEV; desktop dev build for detached windows (the browser preview shows panels in the page only).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | List panels | Settings -> "Panels" | One row per panel (Environments, Sessions, Approvals, Agents, Review, Models, Telemetry, Resources, Usage, Worktrees, Preview, Browser, Files, plus mod panels): description "Shown in the workspace. Close it from its x as well." or "In its own window." with a "Dock" button, and a switch named after the panel |
| 2 | Hide and show | Toggle a switch off then on | Panel leaves/returns to the workspace; the command palette shows "Open <panel>" / "Close <panel>" |
| 3 | Toggle by key | Ctrl+Shift+E/S/D/M/U/F | Environments, Sessions, Review, Models, Usage, Files toggle |
| 4 | Panel menu | A panel's "<title> options" menu | Items: "Collapse/Expand all in this column", "Open in its own window", "Close panel" |
| 5 | Edit layout | Titlebar "Edit layout" | Edit mode: columns show drag handles and "Drop a panel here"; "Remove column"; "Collapse/Expand <panel>" per panel; modules list "Modules in <panel>" |
| 6 | Move and resize | Drag a panel to another column; drag a column edge | Layout updates live; minimum widths keep text readable; keyboard alternative exists (arrow-key move handles; verify) |
| 7 | Detach | Menu "Open in its own window" | A separate OS window titled "<panel> - Imperium" with "<title> options", "Keep above other windows" (pressed state) and "Dock" ("Dock: return to the main window"); the main window lists it under "Windows" with the title "<panel> is in its own window: press to dock it, or drag it into a column" |
| 8 | Dock | "Dock" or Settings -> Panels "Dock" | Panel returns to its column |
| 9 | Presets | Settings -> Panels -> "Layout presets": "Export..." / "Import..." | Export writes a JSON file (panel places, closed panels and modules, never code); Import shows "Replace the current layout with "<name>"?" with Replace and Cancel |
| 10 | Project layout | Row "Project layout": "Save as project layout" / "Use global layout" | The environment gets its own layout (titlebar badge "Project layout", title "<env> uses its own layout; Settings -> Panels switches back to the global one"); a repo layout shows the badge "Repo layout" (title "...from .imperium/layout.json in the repository...") or "Repo layout ignored" with the reason |
| 11 | Reset | "Reset layout" (also in Data and storage) | Defaults restored (Files starts closed) |
| 12 | Narrow window | Resize below the column minimums | Panels move into sheets with a close button ("Close <label>"); titlebar "More panels" reaches the rest. Below 600 px "Edit layout" is dimmed but focusable (aria-disabled); pressing it shows the toast "Editing the layout needs a window at least 600 px wide. Widen the window, then try again." and no editor opens |

Settings covered here (app settings / local layout documents)
Panel visibility, layout and detached windows are stored in the layout document (not in `AppSettings`); `restoreSession` is exercised in SHL-06.

Success criteria

- Layout persists after restart per project; detached windows reopen where they were; a repo layout never runs code and is ignored with a visible reason when invalid.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 6 | Dropping outside | Panel returns to its place |
| 7 | Browser preview | "Open in its own window" unavailable |
| 9 | Import invalid JSON | Error row; layout unchanged |
| 9 | Preset names a panel that does not exist | Skipped with a note |
| 10 | Repo layout file malformed | "Repo layout ignored" badge with the reason |
| 12 | Sheet open and Esc | Closes the sheet and returns focus to the opener |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-2 | Switches reachable | each named by the panel | n/a | stays |
| 5-6 | Moving panels must be possible without a mouse (record the keys; failure = finding) | handles named | drop targets visible beyond colour | focus remains on the moved panel |
| 12 | Sheet is a dialog with a focus trap | "Close <label>" button | sheet scrim contrast | returns to the opener |

Variants

- 1440x900, 1024x700, 560x800; light/dark; reduced motion (no sliding sheets).

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/shell-1: below 600 px "Edit layout" stays focusable (aria-disabled); pressing it shows the toast "Editing the layout needs a window at least 600 px wide. Widen the window, then try again." (F-11).
- 2026-12-20 UX-REWORK/shell-1/fix-r1: step 12 carries the narrow Edit layout result (was a note only).
