# ENV-03: Environment memory, working folder and the environment's configuration file

Persona: user curating what an environment's agents remember and how the project narrows settings.
Goal: edit Memory.md, understand the working folder, and read which of the project's `.imperium/config.toml` lines are applied or refused.
Entry state: existing environment with a folder that has `.imperium/config.toml` containing an allowed narrowing (e.g. `permissions.mode = "ask"`) and a refused line (e.g. a command setting).
Preconditions: F-DEV plus that file. Memory settings (SET-09) at defaults.
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open memory | Edit "Proj" -> "Memory & working folder" | Editor "Memory.md" (description "Notes for this environment only: agents read it at the start of every session here and can add to it.") and "Working folder" with a path and a line like "Memory.md exists; N sessions" or "No Memory.md yet" |
| 2 | Edit notes | Type a note, Save (Ctrl+S) | Saved; a later session's agent can quote it |
| 3 | Understand scratch space | Read "Working folder" | "Each session also gets its own scratch folder below it, deleted when the session is archived." |
| 4 | Open the config view | "Configuration file" | Path `.imperium/config.toml`, a list "Applied" and a list "Refused" with reasons; text about `mcp.trusted_projects`; "This environment has no folder on this machine." when remote |
| 5 | Trust a project for servers | Settings -> Connectors -> `mcp.trusted_projects` (EXT-01) then reopen | Lines that start MCP servers/plugins move from Refused to Applied |
| 6 | Agent writes memory | In a session ask the agent to remember something (policy `memory.write.environment`) | Memory.md gains the entry (or an approval asks first when the policy is "ask") |

Success criteria

- Memory.md content persists on disk and is read by new sessions; the Applied/Refused lists match what `imperium env config <env>` prints.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 1 | New (unsaved) environment | Sections absent (creating) |
| 2 | Save fails (disk) | Danger notice; edit kept |
| 2 | Memory off (`memory.enabled` false, SET-09) | Editor still works; agents ignore it (record whether the section says so: suspected S-09) |
| 4 | No config file | Message that none exists |
| 4 | File invalid TOML | Notice with the parse error; nothing applied |
| 4 | Home | No config section content or "no folder" message |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 2 | Textarea tabbable; Ctrl+S saves | "Memory.md" edit | text 4.5:1 | stays |
| 4 | Lists readable as lists | "Applied" and "Refused" lists named | refused entries marked by text not colour | n/a |

Variants

- 560px; light/dark; monospace rendering at 200% scale (no clipped lines).

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
