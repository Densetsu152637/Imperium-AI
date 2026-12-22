---
section: Changed
---

- The window's title bar and every column are now separate rounded sheets with an 8 px gutter between them and round the window's edge. The gutter comes out of the sheets, so the column minimum widths (220, 360 and 280) are unchanged.
- In the Projects list the selected row carries an accent bar and a heavier title as well as its wash, and a row's ⋯ menu is visible at rest beside the time instead of appearing only on hover. Under a coarse pointer it is always fully shown.
- The title bar names the background service "Imperium Core" with its version, as the rest of the app does.
- A project's folders and a session row's details show in a tooltip that keyboard focus reaches too, as do the hints on the update buttons, and the layout editor says in words how to dock a panel that is in its own window; none is a native title any more.
- The layout editor's bar and its Windows strip are sheets like the panes, with a solid fill.
- After the command palette runs a command, or a dialog closes whose opener is gone, keyboard focus goes to the session pane and shows there; it is no longer left on the page.
- In a narrow Projects list (under 256 px, as at an 860 px window) a session's row shows its title in the place of its time; the time is the last line of the row's tooltip. The side panels' empty-state hints use their panel's whole width, so they stay whole in the default window. The session pane's own ⋯ menu, which Tab reaches, now shows as a small bar in the pane's corner while it holds focus or is open.
- A side panel too low for its empty state shows whole things or none: the title first, then the hint only if all its lines fit, then a bar or action only if it fits whole. Nothing is cut through its letters and no button is drawn in half. What was left out shows as soon as the panel has room, and a control left out shows when the keyboard reaches it. A panel with content still scrolls.
