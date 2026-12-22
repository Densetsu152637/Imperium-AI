---
section: Added
---

- The throwaway sandbox has a macOS backend, Seatbelt: a command reads only the system's program
  folders and its own copy, writes only the copy, its home and its temporary folder, and reaches
  neither the network, the keychain nor other processes. Headless runs and `imperium sandbox exec`
  do not use it yet.
