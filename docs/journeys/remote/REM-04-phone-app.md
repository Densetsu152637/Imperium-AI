# REM-04: The phone app

Persona: user who answers requests and follows sessions from a phone.
Goal: pair the app with a computer, allow a request, read a session, switch computers and unpair.
Entry state: the app installed and not paired; the computer's phone listener on (REM-02).
Preconditions: F-DEV; a phone or emulator with the app; `imperium phone pair --qr` on the computer.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Pair | Paste the pairing link (or type the address, key and code) | The computer is listed and connected |
| 2 | Allow a request | Trigger a permission request on the computer (SES-04), then open Approvals | The request is shown; allowing it resolves it on the computer |
| 3 | Read a session | Sessions -> a session | Its transcript, read-only; links open in the system browser |
| 4 | Switch computers | Pick another computer in the switcher | That computer's requests, sessions and activity |
| 5 | Unpair | Settings -> unpair, confirm the dialog that names the computer | The computer leaves the list and its token is deleted |

Success criteria

- A request is answered only on the connection it came from; the page never shows a token.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Refused or expired code | Pairing refused with the reason; run `imperium phone pair` again |
| 1 | Link made with `--trust system` | Refused with a message |
| 2 | Computer offline | "Not connected", not "Nothing to approve" |
| any | Phone revoked on the computer | Shown as not paired; pair again |
| any | Computer's certificate changed | "This computer's certificate changed: re-pair"; "Pair again" is the only action |

What changed

- 2026-12-23 LAND-547: journey created from PH/5. Not walked.
