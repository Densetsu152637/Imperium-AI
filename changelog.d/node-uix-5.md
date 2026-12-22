---
section: Changed
---

- The Models panel shows a Local models summary (on or off, how many models and how many are loaded)
  with one button that opens the Local models page, and it fits a 280 px side column. Its filter reads
  "Filter models", and a model's id and spec show in a tooltip on its name. Until the app has read
  the local models listing, the summary shows no "on" or "off".
- A setup action that cannot run yet ("Add folder", "Download", "Connect") says why in words under its
  button. An Agents row gives its model, cost and task id in a second line where the panel has room, and
  in a tooltip on hover and keyboard focus.
- In the Review panel a changed file's row folds with one button, and its Accept and Reject sit beside
  it, always shown. Review, Browser, Preview, Resources, Usage, Telemetry, Worktrees, the pull-request
  card and a knowledge agent's section say in words why an action cannot run, or what it is doing, and
  keep their details in tooltips that the keyboard and a tap can reach, not in hover-only titles. A
  Worktrees row lists under it, across the table's width, why Sync, Merge or Remove cannot run; in a
  side column the table is the worktree and its four actions, with who made it, its base line, state
  and size as one line under the name, so the actions stay in view.
- A button that is working (Unload in Resources, Refresh in Worktrees) stays in place and keeps keyboard
  focus; while a model unloads its row's state reads "Unloading…". The reason lines of the Review panel
  and the pull-request card keep their height (the Review panel's holds two lines, for its longest
  reason), so rows and buttons do not move when an action or the session's turn starts and ends.
- The address fields of Preview and Browser, the commit message and the pull-request address are drawn
  as the app's fields, and Preview's and Browser's text and buttons are the size of the other panels'.
