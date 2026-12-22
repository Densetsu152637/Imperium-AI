---
section: Changed
---

- `imperium run --headless` takes `--permission-mode full` and `accept_edits`, `--harness`, `--agent`
  and `--plugin-dir` in an SSH session from another machine too (Windows, and Linux with
  systemd-logind). An SSH session from the machine itself, one whose client is not known, and every
  process an agent started stay refused, and so does everything else that is only the user's over SSH.
  On Windows an administrator's SSH session is refused too, unless the daemon itself runs elevated.
