---
section: Added
---

- The daemon can save a file for the desktop app's editor (`files.write`). A save is refused when
  the file changed, was replaced or was removed since it was opened, when the path leads outside the
  session's folders, and for files in git folders or the daemon's own folders; secret files and files
  that change what agents run need the user's confirmation. Linux replaces the file whole; Windows
  and macOS write it in place, and the save's note says so.
- `files.write_enabled` (on by default, your own `config.toml` only) turns saving from the desktop app
  off; files are then shown read-only.
- A release daemon answers terminals and saves only to a release build of the desktop app, not to a
  development build beside it.
