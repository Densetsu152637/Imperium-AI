---
section: Added
---

- A save from the desktop app's editor (`files.write`) replaces an existing file in one step on
  Windows, macOS and Linux, so a crash or a full disk leaves the old text or the new one. The new
  file keeps the old one's permissions and attributes and, on Windows, its named streams. Where that
  is not possible the file is written in place, and the save's note says so and why: another user's
  file, a compressed, sparse or encrypted one, one on FAT, exFAT or a network share, or one that
  another program goes on holding.
