# SES-04: Tool approvals, permission prompts and questions from the agent

Persona: developer supervising an agent that edits files and runs commands. Mouse and keyboard; second pass keyboard-only.
Goal: answer every permission request deliberately (allow once, deny, always) and answer the agent's questions.
Entry state: session in an environment with a git folder; permission mode "Ask by rules" (default); no allow rules; an agent task that writes a file, runs `cargo test`, and calls `ask_user`.
Preconditions: model able to call tools (or the e2e fake daemon `live(sessionId)` scripting a permission request). Notifications on (SHL-02) for the notification branch.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | See a request arrive | Send "Create notes.txt then run cargo test" | Status badge "Needs attention"; in the conversation a group "Permission request": "Allow **<summary>**?" with buttons Allow, Deny, menu "More ways to allow"; the Approvals panel lists the same request as a card with kind badge, summary, command in a code block, buttons Allow / Deny and "Ways to always allow" |
| 2 | Allow once | Click Allow | Row shows "Allowed"; the tool runs; the Approvals panel card becomes "Allowed once" |
| 3 | Deny | On the next request click Deny | Row "Denied"; the tool result tells the agent it was denied; agent adapts; card says "Denied" |
| 4 | Always for the session | Open "More ways to allow" | Items: for run_command "Always this command, this session" (tooltip "Runs this exact command line again without asking for the rest of the session; any other command still asks."), else "Always this session"; plus "Always allow <pattern>" (tooltip "Adds an allow rule to this environment's permissions (Settings -> Permissions for global rules): ...") when the daemon suggests one. Choose the first |
| 5 | Add a persistent rule | Choose "Always allow <pattern>" on another request | The rule appears in the environment's Permissions section (ENV-04) and is used at the next call |
| 6 | Answer questions | When the agent asks, group "Questions from the agent" appears with options per question, a recommended answer pre-selected and a free-text field; click "Send answers" | Group shows "Answered"; the agent continues with the answers |
| 7 | Approve from notification | With the window in the background | A system notification "needs approval" (if enabled); activating it focuses the window on the request; title gets a dot prefix if "Mark the window title" is on |
| 8 | Capped session | Open a session started from untrusted review comments | The footer shows a warn badge "capped (review wake)"; its tooltip: "Every call that is not a read asks, whatever the mode or the rules say, and an approval covers one call only..."; "More ways to allow" offers no session-wide option |
| 9 | Nothing pending | Open the Approvals panel when idle | Empty state "Nothing to approve - Requests that need your yes or no appear here." |

Success criteria

- Each request is answered exactly once; later identical requests follow the rule chosen; no request stays unanswered after the turn completes.
- After reload each answered request still names its decision: "Denied" (from the denied tool result in the history) and "Allowed" (its tool started); "Allowed for this session" reads "Allowed" after a reload, because the history does not record which allow it was. The rule from step 5 is still in Permissions.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | Two requests at once (subagents) | Each is listed separately, with the agent's name badge for non-root agents; answering one leaves the other pending |
| 2 | Daemon drops before the answer | Failure toast; request re-offered after reconnect or marked expired |
| 2 | Answer from another client (phone, CLI) first | This client's card becomes answered without a second prompt |
| 4 | Session is read-only or capped | Session-wide choices absent |
| 5 | Session is in "Unsorted" after a move (SES-07 step 11) | "Always allow <pattern>" absent: there is no project to keep the rule in. Allow it for the session, or add a global rule in Settings -> Permissions |
| 6 | Free text empty and no recommended answer | "Send answers" still sends the empty answer (check) or is blocked with a hint |
| 6 | Turn stopped meanwhile | Questions remain, answers queue |
| 7 | OS do-not-disturb or "Only when Imperium is in the background" on and window focused | No system notification, in-app indication only |
| any | Mode "Full access" | No prompts except deny/safety-floor items |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1 | Tab to Allow/Deny; Enter answers | Group "Permission request" then the summary; new request announced via the live conversation | Deny (danger ghost) 4.5:1 | After answering focus returns to the composer or next request (verify) |
| 4 | Menu opens with Enter, arrows move, Esc closes | "More ways to allow" menu; items with titles | item text 4.5:1 | returns to the menu button |
| 6 | Options are buttons (pressed state by colour: check it is also exposed as aria-pressed or similar) | "Questions from the agent" group | selected option distinct beyond colour | first question focused |

Variants

- Widths 560/1440; light/dark; forced colours (Allow vs Deny distinguishable by label and icon).
- Reduced motion: no flashing attention state.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
- 2026-12-20 UX-REWORK/shell-1: an answered request names its decision: "Allowed", "Allowed for this session", "Denied", or "Withdrawn: <reason>" when the agent took it back; "Answered" only when the decision is not known (S-17). Steps 2 and 3 changed. In a browser preview the answer goes on the page's own connection (S-01).
- 2026-12-20 UX-REWORK/shell-1/fix-r1: success criterion after reload: decisions come back from the history (deny from the denied tool result, allow from the tool start); once-or-session is not recorded, so it reads "Allowed" (S-17).
- UX-PROJECTS-MOVE/fix-r1: a session moved to "Unsorted" is not offered "Always allow <pattern>"; edge branch added at step 5.
