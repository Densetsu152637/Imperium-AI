# CLI-01: Install, first run, the daemon and updates (light pass)

Persona: desktop user who also opens a terminal now and then.
Goal: install Imperium, confirm the app, the `imperium` command and the daemon work together, find the daemon endpoint, and update.
Entry state: a clean machine or user profile; the installer for the channel (`..._x64-setup.exe`, `.dmg`, `.AppImage` or `.deb`).
Preconditions: download from the releases page of the repository; verify the file source before running (never run an installer from an untrusted copy). Dev checkouts use `cargo build` and `cargo run --bin imperium -- ...` instead.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Install | Run the installer | Installs the desktop app together with `imperium-core` and `imperium`; no daemon runs yet; a Start menu / Applications entry exists |
| 2 | Launch | Open Imperium | ONB-01: window connected; the app started the bundled daemon |
| 3 | Command works | Terminal: `imperium ping` | Prints a reply from the running daemon (it was started by the app); with no daemon running the command starts one |
| 4 | See what keeps it up | `imperium daemon status` | Lists the programs using the daemon and its own work; a daemon that was started by a client exits once nothing uses it |
| 5 | Endpoint for a browser preview or remote client | `imperium daemon endpoint` | JSON with the WebSocket URL and token (the same values the preview's "Daemon URL" and "Token" fields take; treat as a secret) |
| 6 | Start and stop by hand | `imperium daemon start`, `imperium daemon stop`, `imperium daemon autostart enable|disable|status` | Daemon starts in the background, stops gracefully, and (un)registers to start when you log in |
| 7 | Runtime | `imperium runtime install`, `imperium runtime update` | Shows what it would download (source and size) and asks before downloading, as the desktop does (MOD-03) |
| 8 | Update the app | Settings -> Updates (SHL-08); there is no `imperium update` command | The desktop updater installs the new app and CLI together |
| 9 | Uninstall | Remove the app through the OS | The data folder and keychain secrets remain (record what is documented) |

Success criteria

- App, CLI and daemon agree on one data folder (`IMPERIUM_HOME` or the default) and one daemon; versions in `imperium --version` and Settings -> About match.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | SmartScreen / Gatekeeper warning | Documented in the README (record whether it is) |
| 3 | PATH does not include the CLI | Expected after an `.msi`, AppImage or macOS install, which do not change PATH; a terminal opened after the `-setup.exe`, `.deb` or `.rpm` install finds `imperium` |
| 4 | Two daemons attempting to start | One wins ("already running"), the other exits; clients attach to the winner |
| 5 | Daemon not running | Command starts it or fails with a clear message |
| 7 | Offline | Clear error |
| 8 | Different channel | Confirm dialog (SHL-08) |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1 | Installer UI is OS-provided | n/a | n/a | n/a |
| 3-7 | Terminal text output is plain, no colour-only meaning (check help text and errors with `NO_COLOR=1`) | n/a | terminal colours readable on light and dark terminals | n/a |

Variants

- Windows, macOS, Linux; terminals 80x24 and 40 columns (help text wraps); `NO_COLOR=1`.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked. Light coverage by design.
- 2026-12-22 CLOSE-1: step 3's PATH branch names the installers that change PATH. Not walked.
