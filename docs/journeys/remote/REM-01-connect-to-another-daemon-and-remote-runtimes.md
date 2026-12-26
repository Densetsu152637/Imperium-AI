# REM-01: Connect the desktop app to a server

Persona: developer with a self-hosted Imperium server.
Goal: use the desktop workspace on that server and return to the local daemon.
Entry state: desktop app running, with a disposable server profile to add.
Preconditions: a running development fixture or test server with pinned TLS, or a Unix desktop with a known SSH host and agent access to a mounted server socket folder. For TLS, obtain the URL, token and key pin from the operator, then provision the token through the native secret store as described in [Desktop server connections](../../07-desktop-ui.md#desktop-server-connections).

Steps

| # | Intent | Action | Expected visible result |
| --- | --- | --- | --- |
| 1 | Open server settings | Open Settings, then select Servers | Local daemon, any saved servers and an Add server form are visible. |
| 2 | Save a profile | Enter a short name, select Pinned TLS or SSH socket, complete the address and pin or SSH destination and host socket folder, then select Add server | The new profile is listed with Test, Connect and Remove. The SSH socket option is available on Unix. |
| 3 | Verify the destination | Select Test | Settings reports the authenticated server mode. The workspace stays on its current daemon. |
| 4 | Use the server | Select Connect and close Settings | The title bar shows Server. The projects and sessions belong to the server. The session menu offers Archive. Delete and Move are absent, including Move on the project menu. Browser takeover, auto-merge enable and plugin approval are absent. |
| 5 | Inspect a plugin's secret requirements | Open Plugins, select Installed and open Secrets on a fixture plugin with required secrets | The panel lists the Docker secret file paths and marks missing files. The panel contains no input for a value. |
| 6 | Restore the local workspace | Return to Settings → Servers and select Use local daemon | The Server badge disappears and the local projects return. Delete and Move appear again for eligible local sessions, and the project menu offers to move the open session. |
| 7 | Clean up | Select Remove on the fixture profile | The profile disappears. Reload reopens the local connection. |

Success criteria

- The app reopens the selected profile after a reload and verifies the server's identity again.
- Switching back restores the local workspace. A local command issued for a remote handle is refused.
- The selected profile and its address can be shown without exposing credentials in Settings or the native bridge response.

Edge and error branches

| Step | Condition | Expected result and recovery |
| --- | --- | --- |
| 2 | Relative SSH folder or malformed pin | Settings reports invalid metadata. Correct it before connecting. |
| 3–4 | A valid pin names the wrong key | Settings reports a pin mismatch. The server workspace and badge stay absent and no credential is sent. Correct the saved profile with a verified pin. |
| 3–4 | Host key missing, authentication fails, or the endpoint folder is wrong | Settings reports a connection error. Confirm the known host, SSH agent and mount path before retrying. |
| 4 | A request to allow, deny, or answer a question is refused | The request stays open with the failure notice. A successful answer updates the current server's transcript. |
| 4 | Merge a branch with its own worktree | The merge preview and confirmed result come from the selected server. |
| 4 | Switch while a move or merge is open | The old confirmation closes. A response received after the switch cannot reopen it for a session with the same ID. |
| 4 | Server closes the connection | The disconnected banner appears. Retry reopens the profile and repeats verification. Use local daemon switches back explicitly. |

Accessibility per step

| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| --- | --- | --- | --- | --- |
| 1–3 | Tab enters each named field and action, and Enter submits | Settings and the selected server pane have accessible names. Test reports its result in a notice. | Check light and dark themes | Focus follows the active Settings control. |
| 4–7 | Use Tab and Enter for connection actions and session menus | The connection status changes and the Server badge has visible text. | Check narrow and wide widths | After closing Settings, the workspace controls are reachable. |

Variants

- 560 px and 1440 px, light and dark.
- Browser development preview keeps its existing daemon URL and token form. For a remote environment runtime, use [ENV-02](../environments/ENV-02-runtime-and-worktree-overrides.md) after connecting.

What changed

- 2026-12-26 63/10 added desktop server profiles, the native connection, authenticated capability filtering and return to the local daemon.
