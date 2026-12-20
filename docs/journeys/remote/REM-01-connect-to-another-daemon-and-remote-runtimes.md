# REM-01: Use the app against another daemon, and run an environment on a remote host

Persona: developer with a daemon on a server or a second machine.
Goal: attach the interface to a daemon that is not the bundled one, and run an environment's tools over SSH (or in WSL/Docker).
Entry state: a second daemon reachable at `ws://host:port/rpc` with its token (read from that daemon's `<data>/daemon.json`, or via an SSH forward); the desktop app or browser preview (method B).
Preconditions: SSH host configured; desktop dev build for the app-owned calls (user-only settings only work when the app is attached to the local daemon: the app refuses to make its user calls on another one).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Reach the connect form | In the browser preview with no daemon saved, or when the daemon is down | Banner "Imperium Core is not connected." with fields "Daemon URL" (placeholder ws://127.0.0.1:port/rpc), "Token" (placeholder token), Connect and Retry |
| 2 | Connect | Fill both and click Connect | App loads the other daemon's environments and sessions; the URL and token are saved in local storage for the next visit |
| 3 | Use it | Start a session | Works as local; About shows that daemon's version and protocol (Settings -> About "imperium-core") |
| 4 | Attached to a non-local daemon | Open Settings -> Permissions and try Save | The app's own connection refuses calls for a daemon that is not the local one ("an approval by number must never answer an unrelated request on another daemon"); the user sees an error (record wording; suspected S-01/S-02) |
| 5 | Remote runtime | Environment -> Folders & runtime -> Runtime "SSH" -> host `user@host:22`, Save, Test (ENV-02) | Test passes; sessions run commands on the host; paths are paths on the host |
| 6 | Permissions on a remote runtime | Environment -> Permissions | Hint switches to "Absolute paths inside the runtime" (placeholder /home/me/.cargo); global grants are not applied ("Environments in a container, WSL, or over SSH get only their own paths") |
| 7 | Disconnect | Stop the other daemon | Banner returns; messages cannot send; reconnect restores |

Success criteria

- The interface shows the remote daemon's state; the saved connection is reused after reload; remote runtime sessions execute on the remote host (verify `hostname` in a tool call).

Edge and error branches
| Step | Condition | Expected result and recovery |
| 2 | Wrong token | Connect fails with an error; token field kept for correction |
| 2 | Plain ws:// over a network | Allowed for loopback and forwarded ports; record whether a warning exists for remote plain WebSocket (suspected S-14) |
| 5 | Host key unknown / auth fails | Test shows the SSH error |
| 5 | Latency | Spinner "Testing..."; no timeout hang (record max wait) |
| 7 | Pending approvals | Show again on reconnect |
| 1 | Inside the desktop app | The bundled daemon is found automatically; the form is not shown unless it fails |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-2 | Fields labelled "Daemon URL", "Token"; Enter connects | banner is an alert | warn text 4.5:1 | first field focused (verify) |

Variants

- 560px; light/dark.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/shell-1: banner text now names "Imperium Core" (F-23).
