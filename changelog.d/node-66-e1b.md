---
section: Added
---

- The daemon can save a file for the desktop app's editor (`files.write`). A save is refused when
  the file changed, was replaced or was removed since it was opened, when the path leads outside the
  session's folders, and for files in git folders or the daemon's own folders; secret files and files
  that change what agents run need the user's confirmation. Linux replaces the file whole; Windows
  and macOS write it in place, and the save's note says so.
