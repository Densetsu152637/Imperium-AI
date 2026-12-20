# WT-01: Worktree settings: when sessions use worktrees, where they go, and cleanup

Persona: developer running parallel sessions on one repository.
Goal: set the default worktree mode, location, branch naming, base, cleanup and limits, and migrate the older folder setting.
Entry state: a git environment; defaults (`worktrees.mode` on-request, location in-repo? record the actual default); a legacy `sessions.worktree_dir` set in the user config for the migration branch.
Preconditions: F-DEV; desktop dev build (`worktrees.*` are user-only).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Open | Settings -> "Worktrees" | If the legacy setting exists: notice titled "Older worktree folder setting" with a "Move to Worktrees settings" button; row "New worktrees go to" ("For every environment without a worktree folder override of its own. Auto-fix worktrees for pull requests always go in the data folder."); then the rows below |
| 2 | Migrate | "Move to Worktrees settings" | Legacy key is removed, `worktrees.location` becomes custom with the old path; the notice disappears; the key `sessions.worktree_dir` is hidden from every pane and from search |
| 3 | Mode | "Worktrees for new sessions (default)": off, on-request, per-session | off: a worktree request shares the folders with a notice; on-request: only when a session asks (New session switch "Start in a new worktree"); per-session: every new session in a git environment starts on one unless it asks not to |
| 4 | Location | "Worktree location": in-repo, data, sibling, custom; "Custom worktree path" (template with {repo} {branch} {session} {task}) | "New worktrees go to" row shows the resolved example path |
| 5 | Naming and base | "Worktree branch prefix", "Worktree base" (head, default, or a ref name) | New worktrees get branches named <prefix>/...; start from the base |
| 6 | Cleanup | "Worktree cleanup": manual, on-archive, on-merge; "Keep unmerged worktrees" | Archiving or merging removes (or keeps) the folder accordingly; unmerged work is protected when the switch is on |
| 7 | Limits | "Most worktrees", "Most worktree disk (GB)" | Creating beyond the limit is refused with a message naming the limit |
| 8 | Prove | Start a session with the New session switch on | A worktree appears at the resolved path (WT-02 shows it) |

Settings in this journey
| Key | Row label | Control | Values | Who may set |
| --- | --- | --- | --- | --- |
| `sessions.worktree_dir` | Worktree folder | text (path) | Deprecated: use worktrees.location. Where sessions started in a git worktree put it, as <folder>/<repo>/<br... | user only |
| `worktrees.mode` | Worktrees for new sessions (default) | select | off, on-request, per-session | user only |
| `worktrees.location` | Worktree location | select | in-repo, data, sibling, custom | user only |
| `worktrees.custom_path` | Custom worktree path | text | Where worktrees go with worktrees.location = custom: an absolute folder outside the repository. A plain fol... | user only |
| `worktrees.branch_prefix` | Worktree branch prefix | text | What the branch of a session's or writer's worktree starts with, such as imperium/. Empty, or ending in / o... | user only |
| `worktrees.base` | Worktree base | text | What a new worktree starts from: head (the repository's current HEAD; a writer always starts from its deleg... | user only |
| `worktrees.cleanup` | Worktree cleanup | select | manual, on-archive, on-merge | user only |
| `worktrees.keep_unmerged` | Keep unmerged worktrees | toggle | Automatic cleanup never removes a worktree with uncommitted changes or commits its base lacks; it is listed... | user only |
| `worktrees.max_worktrees` | Most worktrees | number | Most worktrees the daemon makes per repository; a new one is refused above it. | user only |
| `worktrees.max_disk_gb` | Most worktree disk (GB) | number | Most disk the worktrees the daemon made may take per repository, in gigabytes; a new one is refused above it. | user only |

Success criteria
- The first new worktree lands at the displayed location with the prefix; cleanup follows the setting; settings persist after restart.

Edge and error branches
| Step | Condition | Expected result and recovery |
| 2 | Migration fails (permissions) | Notice with the reason; legacy value untouched |
| 4 | Custom path not absolute or with unknown placeholder | Daemon rejects on save |
| 4 | Environment override (ENV-02) | Overrides this setting; row says "Inherited" in the environment |
| 5 | Unknown base ref | Session creation refuses with the git error |
| 7 | Limits at 0 | Treated as no limit (record) |
| any | Browser preview | Save fails (S-01) |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| 1-7 | Settings row protocol (README SRP) | as SRP; the notice announced as status | warn notice 4.5:1 | stays on the changed row |

Variants
- As SRP.

What changed
- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked.
