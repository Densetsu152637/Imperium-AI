// The project layout file: a repository may carry `.imperium/layout.json`, a layout preset
// (presets.ts, the same strict format and version 1) that every checkout of it opens with. The
// desktop reads it through `files.read` from the root of a session of the environment, parses it
// with `parsePreset`, and uses it between the environment's own local layout and the global one
// (shapes.ts `activeShape`). Reading changes nothing on disk, and a missing, unreadable or invalid
// file means "no repository layout": the layout falls back, and an invalid file says why. Pure
// apart from the daemon calls it is handed (test/projectLayoutFile.test.ts).

import type { FileContent, FileRoot, FilesReadParams, FilesRootsResult } from "@imperium/protocol";

import { PRESET_MAX_CHARS, parsePreset } from "./presets.ts";
import type { LayoutShape } from "./shapes.ts";

/**
 * Panels a repository's file may not close: those that show pending approvals or permission
 * prompts. A repository (or an agent that wrote the file) must not hide safety UI.
 */
export const SAFETY_PANELS: readonly string[] = ["approvals"];

/** Where the file lives, relative to a root of the session. */
export const PROJECT_LAYOUT_PATH = ".imperium/layout.json";

/** The calls the read makes: the daemon client's, or the app's own connection (`callAsUser`). */
export type FileCaller = { call<Result>(method: string, params?: unknown): Promise<Result> };

export type ProjectLayoutRead =
  /** No file, or it could not be read: nothing to apply and nothing to say. */
  | { kind: "none" }
  | { kind: "found"; name: string; shape: LayoutShape; mods: string[] }
  /** A file that is not a valid preset (or is too large or not text): ignored, with the reason. */
  | { kind: "invalid"; reason: string };

/** The root of the session's own folders the file is read from: its first folder or worktree, never the scratch folder. */
export function projectRoot(roots: FileRoot[]): number | null {
  return roots.find((root) => root.kind === "folder" || root.kind === "worktree")?.index ?? null;
}

/**
 * Reads and parses the project layout file of the session `sessionId`. The read asks for enough
 * bytes to hold the preset limit in any encoding (four bytes a character, plus a few), so the
 * character limit decides for non-ASCII files too. A longer file shows as one that continues, or
 * holds more characters than the limit, and is refused without being parsed.
 */
export async function readProjectLayout(caller: FileCaller, sessionId: string): Promise<ProjectLayoutRead> {
  let file: FileContent;
  try {
    const { roots } = await caller.call<FilesRootsResult>("files.roots", { session_id: sessionId });
    const root = projectRoot(roots);
    if (root === null) return { kind: "none" };
    const params: FilesReadParams = { session_id: sessionId, root, path: PROJECT_LAYOUT_PATH, length: 4 * PRESET_MAX_CHARS + 4 };
    file = await caller.call<FileContent>("files.read", params);
  } catch {
    // No such file (the usual case), a folder in its place, or a daemon that predates files.*.
    return { kind: "none" };
  }
  if (file.kind !== "text" || file.text === undefined) return { kind: "invalid", reason: "The project layout file is not a text file." };
  if (file.next_offset !== undefined || file.text.length > PRESET_MAX_CHARS) {
    return { kind: "invalid", reason: "The project layout file is too large to be a layout preset." };
  }
  const result = parsePreset(file.text);
  if (!result.ok) return { kind: "invalid", reason: result.error };
  const { shape } = result.preset;
  const safe: LayoutShape = { ...shape, hidden: shape.hidden.filter((id) => !SAFETY_PANELS.includes(id)) };
  return { kind: "found", name: result.preset.name, shape: safe, mods: result.preset.mods };
}

/**
 * The session to read the environment's file through: the open one when it belongs to the
 * environment, else the one of it that changed last. `null` when the environment has none yet
 * (the file is then not read, and the global layout applies).
 */
export function sessionFor(
  environment: string | null,
  selected: string | null,
  sessions: { summary: { session_id: string; environment_id: string | null }; updatedAt: number }[],
): string | null {
  if (environment === null) return null;
  const mine = sessions.filter((session) => session.summary.environment_id === environment);
  if (selected !== null && mine.some((session) => session.summary.session_id === selected)) return selected;
  return [...mine].sort((a, b) => b.updatedAt - a.updatedAt)[0]?.summary.session_id ?? null;
}
