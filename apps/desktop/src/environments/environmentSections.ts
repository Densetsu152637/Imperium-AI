// The sections of the environment window (pure, so which sections show is tested without a window).

export type EnvironmentSectionId = "general" | "folders" | "agents" | "memory" | "config" | "permissions" | "danger";

export type EnvironmentSection = { id: EnvironmentSectionId; label: string };

const ALL: EnvironmentSection[] = [
  { id: "general", label: "General" },
  { id: "folders", label: "Folders & runtime" },
  { id: "agents", label: "Agents" },
  { id: "memory", label: "Memory & working folder" },
  { id: "config", label: "Configuration file" },
  { id: "permissions", label: "Permissions" },
  { id: "danger", label: "Danger zone" },
];

type Kind = { creating: boolean; builtin: boolean };

/**
 * The sections to show. A new environment has no working folder, configuration file or delete yet;
 * Home (the built-in environment) cannot be deleted.
 */
export function sectionsFor({ creating, builtin }: Kind): EnvironmentSection[] {
  return ALL.filter((section) => {
    if (section.id === "memory" || section.id === "config") return !creating;
    if (section.id === "danger") return !creating && !builtin;
    return true;
  });
}

/** The section to open on: the delete confirmation's when asked for and available, else General. */
export function initialSection(kind: Kind, confirmDelete: boolean): EnvironmentSectionId {
  return confirmDelete && sectionsFor(kind).some((section) => section.id === "danger") ? "danger" : "general";
}

/** Whether a section's pane is hidden. Panes stay mounted, so an agent draft survives a switch. */
export const paneHidden = (selected: EnvironmentSectionId, pane: EnvironmentSectionId): boolean => selected !== pane;

/** What Ctrl+S / Enter saves: the agent form while one is shown and holds unsaved changes, else the
 * environment (an open form with nothing to save does not take the shortcut from it). */
export const saveTarget = (agentFormOpen: boolean, agentFormDirty: boolean): "agent" | "environment" =>
  agentFormOpen && agentFormDirty ? "agent" : "environment";

/** The footer Save waits while the agent form holds unsaved changes (saving would drop them). */
export const footerSaveBlocked = (agentFormDirty: boolean): boolean => agentFormDirty;

/**
 * What a close request does: close at once when nothing is unsaved; otherwise ask first. While
 * asking, a click on the X or backdrop discards, but Esc (`fromKey`) only dismisses the question,
 * so a double or held Esc never throws work away.
 */
export const closeAction = (dirty: boolean, confirming: boolean, fromKey = false): "close" | "confirm" | "dismiss" => {
  if (!dirty) return "close";
  if (!confirming) return "confirm";
  return fromKey ? "dismiss" : "close";
};

/** Whether anything in the window is unsaved. */
export const environmentDirty = (edits: Record<string, boolean>): boolean => Object.values(edits).some(Boolean);

/**
 * The worktree folder override as typed, trimmed; empty means the environment has none of its
 * own. With a remote runtime the override does not apply, so nothing typed counts as a change and
 * nothing is sent (the window says so: `remoteWorktreeNotice`).
 */
export const worktreeDirDraft = (
  saved: string | null | undefined,
  typed: string,
  remote = false,
): { changed: boolean; value: string } => {
  const value = typed.trim();
  return { changed: !remote && value !== (saved ?? ""), value };
};

/**
 * The three worktree on/off and folder controls, named for what each does: the new-session switch
 * (a new worktree for this one session), the environment's switch (the repositories' own existing
 * worktrees), and the environment's folder override. `worktrees.mode` (Settings → Worktrees) is
 * the default for new sessions.
 */
export const WORKTREE_LABELS = {
  newSession: "Start in a new worktree",
  newSessionHint: "Creates a new git worktree and branch for this session, so its changes stay apart from your checkout",
  projectWorktrees: "Use the repositories' existing worktrees",
  projectWorktreesHint:
    "Sessions can also use the worktrees the folders' repositories already have (the ones git worktree list shows, including new ones), as they use the folders. It makes no worktree. Local folders only; a session started in its own worktree keeps to it.",
  override: "Worktree folder override",
  overrideHint:
    "Where this environment's new worktrees go instead of the location in Settings → Worktrees, as <folder>/<repo>/<branch> (its writer subagents' worktrees too). A plain absolute folder; no templates. Empty: the Settings → Worktrees location, shown greyed out. Applies to sessions started afterwards.",
} as const;

/** The override field's placeholder: the location it inherits when left empty. */
export const worktreeOverridePlaceholder = (inherited: string | null | undefined): string =>
  inherited ? `Inherited: ${inherited}` : "Inherited from Settings → Worktrees";

/**
 * What a remote runtime says about the override, which applies to local runtimes only: a folder
 * typed while the runtime is remote is not saved, so it is said rather than dropped silently.
 */
export const remoteWorktreeNotice = (remote: boolean, typed: string): string | null => {
  if (!remote) return null;
  return typed.trim()
    ? `A worktree folder override applies only when the runtime is this machine: ${typed.trim()} is not saved with this runtime. Clear it, or choose This machine.`
    : "A worktree folder override applies only when the runtime is this machine; this runtime's sessions use no worktrees of this machine.";
};
