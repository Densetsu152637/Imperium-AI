---
section: Added
---

- The throwaway sandbox has a macOS backend, Seatbelt: a command reads only the system's program
  folders and its own copy, writes only the copy, its home and its temporary folder, and reaches
  neither the network, the keychain nor other processes. Headless runs on macOS use it, so their
  commands run in the copy instead of being refused. `imperium sandbox exec` does not use it yet.
