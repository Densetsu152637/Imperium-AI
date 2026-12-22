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
  Worktrees row lists under its name why Sync, Merge or Remove cannot run.
- A button that is working (Unload in Resources, Refresh in Worktrees) stays in place and keeps keyboard
  focus, and the reason lines of the Review panel and the pull-request card keep their height, so rows
  and buttons do not move when an action starts and ends.
