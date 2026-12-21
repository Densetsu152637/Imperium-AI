# EXT-04: Agent files (Connectors -> Agents): create, edit, delete, and project agents

Persona: user defining helper agents in files that the main agent can delegate to.
Goal: write a helper agent, scope its tools, keep it per-project or per-user, and know when a project's agent files load.
Entry state: no agent files; a project folder with `.claude/agents` or `.imperium/agents` containing one valid and one invalid file.
Preconditions: F-DEV; the project folder is not yet in `mcp.trusted_projects` (to see the not-loaded state).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open | Connectors -> tab "Agents" | Groups "Your agents" and "This project" (".claude/agents" and ".imperium/agents" of the selected environment); body "An agent file names a helper the main agent can delegate to, with its own instructions and, if you like, a narrower set of tools."; button "New agent" |
| 2 | New agent | "New agent" | Editor: "File name" (placeholder reviewer.md) and "Agent file" text area with a front-matter template |
| 3 | Save | Ctrl+S or Save | "Saved. New sessions use it." (and the list row appears); "The file was not saved" with the reason on failure |
| 4 | Project agent not loaded | Open "This project" rows | Text "Sessions do not load this project's agent files until the folder is in mcp.trusted_projects. Saving changes the file only."; badges "Not loaded" |
| 5 | Invalid file | The invalid row | Badge "Cannot be used"; list "Problems" with the line reasons; title "This file cannot be used as it is" |
| 6 | Read-only names | A name the app will not write (Windows device names) | Badge "Read only", title "Its name is one the app does not write or delete, such as a Windows device name." |
| 7 | Delete | Row menu "More for <name>" -> Delete -> "Delete <name>" confirm: Delete / Cancel | File removed |
| 8 | Search | Search box | "No agent files match the search." when none |
| 9 | Use it | In a session ask the main agent to delegate to the helper | The Agents panel shows the subagent with the helper's name and tool limits |

Success criteria

- File exists in the expected folder with the edited content; sessions started afterwards can delegate to it; invalid files never run.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 2 | Name without .md or illegal characters | Inline error; not saved |
| 2 | Name exists | Overwrite confirmation or refusal (record) |
| 3 | Disk error | "The file was not saved" notice, editor keeps text |
| 4 | Folder trusted | Rows lose "Not loaded" |
| 7 | Delete a file a session is using | Running sessions keep their copy |
| 1 | Not connected | "Not connected - Connect to imperium-core to manage agent files." |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 2 | Text area keyboard-editable; Tab leaves it | "Agent file" edit | code 4.5:1 | returns to the list after save |
| 7 | Confirm buttons | labelled "Delete <name>" | danger 4.5:1 | initial focus Cancel (verify) |

Variants

- 560px; light/dark; monospace editor at 200% scale.

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
