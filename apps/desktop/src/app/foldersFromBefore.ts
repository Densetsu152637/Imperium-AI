// Which folders the one-time move to environments (migrateProjects.ts) adopts: only the folders
// the user opened in this app before environments existed (the layout's `folders` and `project`).
// Session folders are never adopted (F-04): a fresh window (a new browser profile, cleared
// storage) runs the move again, and the sessions it lists include git worktrees made outside
// Imperium, the scratch homes of bare-folder sessions (`<data>/home/sessions/<hex>`), and the
// folders of sessions an agent, a schedule or auto-fix started, none of which the user chose as a
// place to work. Leaving all session folders out is the safe choice: a folder the user wants is
// one click away in New environment, while a wrong environment is clutter they must delete.

/** The folders to make environments of, in order, without repeats. */
export const foldersFromBefore = (layout: { folders: readonly string[]; project: string | null }): string[] =>
  [...new Set([...layout.folders, ...(layout.project ? [layout.project] : [])])];
