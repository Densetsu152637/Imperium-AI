# SHL-09: Toasts, failure notices, the downloads card and losing the daemon

Persona: user who needs to notice problems without being interrupted by them.
Goal: see failures as toasts that stay until read, act on them, keep downloads visible, and recover when the daemon goes away.
Entry state: a session open; a model download running (MOD-01); GitHub auto-fix enabled on a scratch PR (SET-13) for the automation failure branch.
Preconditions: F-DEV; ability to stop the daemon (SHL-07) and to make an action fail (a deleted folder, a refused call).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Provoke a failure | Rename a session on a stopped daemon, or open a file that no longer exists | A toast in the bottom-right "Notifications" stack with a title and the reason; it is a `role=alert`, so it announces itself, and stays until dismissed |
| 2 | Act on it | Use the toast's action button where it has one (for example retry) | The action runs and the toast clears |
| 3 | Dismiss | Click the dismiss control | Toast leaves; others stay |
| 4 | Stack with downloads | Start a model download | The "Downloads" card sits under the toasts (aria "Model downloads"); the stack lifts so it never covers the composer's send button |
| 5 | Automation failures | Let GitHub auto-fix fail on a PR | A failure toast from the daemon naming the PR and the cause; untrusted text is shown as text only |
| 6 | Lose the daemon | Stop the daemon (SHL-07) | The title bar's connection text changes from "Imperium Core <version>" to "Disconnected"; banner "Imperium Core is not connected." with Retry, a rounded sheet of its own under the title bar; the composer is disabled (tooltip "Imperium Core is not connected"); panels show "Not connected" empty states |
| 7 | Regain it | Start the daemon, or Retry | Banner clears; the title bar says "Imperium Core <version>" again; sessions list returns; pending toasts remain until dismissed; a message typed meanwhile is still in the box |

Success criteria

- No failure is only a console message; no toast disappears before it can be read; the stack never hides the send button; offline is explained in one place and recovers without a reload.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Many failures at once | Stack is bounded and scrolls, or collapses to a count (record) |
| 1 | Reduced motion | Toasts appear without sliding |
| 4 | Narrow window (560px) | Stack and card fit inside the window |
| 6 | Window detached | Detached panel windows show the same banner |
| 6 | Wrong token after restart | Connect form (ONB-01) |
| any | Toast text contains markup | Rendered as text |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-3 | Toast buttons reachable by Tab without stealing focus on arrival | alert read immediately, once | danger toast 4.5:1 | focus unchanged until the user tabs in |
| 6 | Retry reachable | banner announced | warn banner 4.5:1 | stays |

Variants

- 560 and 1440; light/dark; forced colours (toast boundary visible).

What changed

- 2026-12-20 UX-JOURNEYS/map-fix-r1: journey added (surface-completeness pass).
- 2026-12-20 UX-REWORK/shell-1: step 6: the banner and Send tooltip name "Imperium Core"; empty lists say where to reconnect (F-12, F-23).
- 2026-12-20 UX-REWORK/shell-1/fix-r1: F-23 is partly done: banners and empty states say "Imperium Core", but the titlebar shows the daemon's own name "imperium-core <version>", and Settings -> Daemon and the mods keep other names (open for shell-2).
- 2026-12-22 UIX/3: steps 6 and 7: the title bar names the core "Imperium Core <version>" (the titlebar part of F-23); the banner is a sheet with the panes' gutter. Settings -> Daemon and the mods keep their names.
