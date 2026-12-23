// File references: the `path:line[:column]` a reply names, the file an address points to, and the
// file of a Review row. This module finds them in text and asks Imperium Core where each one lies.
// Whether a path may open is never decided from its spelling here: `files.locate` resolves it,
// links included, and judges the result against the session's folders, and `files.stat` says
// whether a file is there. The transcript (panels/FileLink.tsx), the Review panel, the Files panel
// and the terminal use it. Pure apart from the calls it is handed and the one held resolver, so
// node's test runner covers it (test/fileLinks.test.ts).

import type { FilesLocateResult, FilesStatResult, ReviewFile } from "@imperium/protocol";

import { absolutePath, type FileCaller } from "../files/content.ts";
import { lineKind } from "../review/review.ts";
import { cell } from "../shared/cell.ts";

/** A path as written, and the position after it (both count from 1). */
export type FileReference = { path: string; line?: number; column?: number };

// ---- finding references -------------------------------------------------------------------------

/** `path:12`, `path:12:3` or `path:12-20` (a range opens at its first line). */
const POSITION = /^(.+?):(\d{1,7})(?:-\d{1,7}|:(\d{1,7}))?$/u;
/** Control and format characters (direction, zero-width) and line separators: a path that holds one may not be what it looks like. */
const HIDDEN = /[\p{Cc}\p{Cf}\u2028\u2029]/u;
/** A run of text that can hold a reference: prose is cut at spaces, quotes and separators. */
const TOKEN = /[^\s<>"'`,;|]+/g;
const LONGEST = 1024;
/** The most links made from one piece of text; the rest of a hostile reply stays text. */
export const MAX_LINKS = 200;

/** `text` split into a path and the position after it; text without a position is the path alone. */
export function splitPosition(text: string): FileReference {
  const [, path, line, column] = POSITION.exec(text) ?? [];
  if (path === undefined || Number(line) < 1) return { path: text };
  return { path, line: Number(line), ...(column !== undefined && Number(column) >= 1 ? { column: Number(column) } : {}) };
}

/** Whether `path` reads as a file's path: a separator or an extension, and no scheme, port or hidden character. */
function pathLike(path: string): boolean {
  if (HIDDEN.test(path) || /[\\/]$/.test(path)) return false;
  // The only colon a path may hold is a drive's.
  if (path.replace(/^[a-z]:(?=[\\/])/i, "").includes(":")) return false;
  return /[\\/]/.test(path) || /\.[a-z][\w+-]{0,9}$/i.test(path);
}

/** The reference `text` is as a whole (`src/lib.rs:12`); null for anything else, a path without a line included. */
export function parseReference(text: string): FileReference | null {
  if (text.length > LONGEST) return null;
  const reference = splitPosition(text);
  return reference.line !== undefined && pathLike(reference.path) ? reference : null;
}

/** Part of a text: plain, or a reference with the text it stands under. */
export type LinkPiece = string | { text: string; reference: FileReference };

/** `text` cut into plain parts and references, in order; joined, the parts are `text` again. */
export function linkPieces(text: string): LinkPiece[] {
  const pieces: LinkPiece[] = [];
  let at = 0;
  let links = 0;
  for (const match of text.matchAll(TOKEN)) {
    if (links === MAX_LINKS) break;
    const lead = /^[([{]*/.exec(match[0])![0].length;
    const token = match[0].slice(lead).replace(/[)\]}.:!?]+$/, "");
    const reference = parseReference(token);
    if (!reference) continue;
    const start = match.index + lead;
    if (start > at) pieces.push(text.slice(at, start));
    pieces.push({ text: token, reference });
    at = start + token.length;
    links += 1;
  }
  if (at < text.length) pieces.push(text.slice(at));
  return pieces;
}

/** Where a Markdown link's address leads: out of the app or within the page (`web`, left as it is), to a file, or nowhere. */
export type HrefTarget = { kind: "web" } | { kind: "file"; reference: FileReference } | { kind: "none" };

/**
 * Sorts the address of a Markdown link standing under `text`. The Markdown renderer empties an
 * address whose scheme it does not know, and `lib.rs:12` or `C:\a.rs:1` look like one: the text is
 * then the only place left that can name the file.
 */
export function hrefTarget(href: string, text: string): HrefTarget {
  if (href === "") {
    const written = parseReference(text.trim());
    return written ? { kind: "file", reference: written } : { kind: "none" };
  }
  if (href.startsWith("#") || /^[a-z][a-z0-9+.-]*:/i.test(href)) return { kind: "web" };
  const [address, fragment = ""] = href.split("#", 2);
  const line = Number(/^L(\d{1,7})/.exec(fragment)?.[1] ?? 0);
  try {
    const reference = splitPosition(decodeURIComponent(address));
    return { kind: "file", reference: reference.line === undefined && line >= 1 ? { ...reference, line } : reference };
  } catch {
    // A percent escape that is not valid.
    return { kind: "none" };
  }
}

// ---- where a reference lies ---------------------------------------------------------------------

/** What Imperium Core says of a path: a file of the session, refused (with its reason), not there, or no answer. */
export type FileVerdict =
  | { kind: "file"; root: number; path: string }
  | { kind: "refused"; reason: string }
  | { kind: "missing"; reason: string }
  | { kind: "unknown"; reason: string };

const INVALID_PARAMS = -32602;
const FOLDER: FileVerdict = { kind: "refused", reason: "this names a folder, not a file" };
const MISSING: FileVerdict = { kind: "missing", reason: "there is no such file in the session's folders" };

/** Asks where `path` lies and whether a file is there. Never rejects: a failed call is `unknown`. */
async function place(caller: FileCaller, sessionId: string, path: string): Promise<FileVerdict> {
  try {
    const found = await caller.call<FilesLocateResult>("files.locate", { session_id: sessionId, path });
    if (found.path === "") return FOLDER;
    const { files } = await caller.call<FilesStatResult>("files.stat", { session_id: sessionId, files: [{ root: found.root, path: found.path }] });
    const stat = files[0];
    if (!stat?.exists) return MISSING;
    if (stat.folder) return FOLDER;
    return stat.refusal ? { kind: "refused", reason: stat.refusal } : { kind: "file", root: found.root, path: found.path };
  } catch (failure) {
    const reason = failure instanceof Error ? failure.message : String(failure);
    return { kind: (failure as { code?: unknown } | null)?.code === INVALID_PARAMS ? "refused" : "unknown", reason };
  }
}

/** Says where paths of one session lie. */
export type LinkResolver = {
  /** For a link being drawn: asked one at a time, while the window is idle, and remembered once a file or a refusal. */
  resolve(path: string): Promise<FileVerdict>;
  /** For something the user just did: asked at once. */
  resolveNow(path: string): Promise<FileVerdict>;
  /** The session is not the open one any more: what still waits is not asked. */
  close(): void;
};

/** Waits until the window has nothing better to do (WebKit has no idle callback: the next task there). */
const whenIdle = (): Promise<void> =>
  new Promise((resolve) => {
    if (typeof requestIdleCallback === "function") requestIdleCallback(() => resolve(), { timeout: 500 });
    else setTimeout(resolve, 0);
  });

export function createLinkResolver(caller: FileCaller, sessionId: string, idle: () => Promise<void> = whenIdle): LinkResolver {
  const settled = new Map<string, FileVerdict>();
  const waiting = new Map<string, Promise<FileVerdict>>();
  let last: Promise<unknown> = Promise.resolve();
  let closed = false;
  const resolveNow = async (path: string): Promise<FileVerdict> => {
    const verdict = await place(caller, sessionId, path);
    // A file that is not there may be written later, and a failed call may work the next time.
    if (verdict.kind === "file" || verdict.kind === "refused") settled.set(path, verdict);
    return verdict;
  };
  const ask = async (path: string): Promise<FileVerdict> => {
    await idle();
    waiting.delete(path);
    return closed ? { kind: "unknown", reason: "the session was closed" } : resolveNow(path);
  };
  return {
    resolve(path) {
      const known = settled.get(path);
      if (known) return Promise.resolve(known);
      const asked = waiting.get(path);
      if (asked) return asked;
      const answer = last.then(() => ask(path));
      last = answer;
      waiting.set(path, answer);
      return answer;
    },
    resolveNow,
    close: () => {
      closed = true;
    },
  };
}

/** The open session's resolver; null with no session open or no connection. `useFiles` keeps it. */
const current = cell<LinkResolver | null>(null);
const listeners = new Set<() => void>();

export const linkResolver = (): LinkResolver | null => current.get();

export function setLinkResolver(next: LinkResolver | null): void {
  current.get()?.close();
  current.set(next);
  for (const listener of [...listeners]) listener();
}

/** Calls `listener` whenever the resolver changes; returns the way to stop. */
export function onLinkResolver(listener: () => void): () => void {
  listeners.add(listener);
  return () => void listeners.delete(listener);
}

// ---- Review rows --------------------------------------------------------------------------------

/** The full path of a changed file, as its repository's folder is written. */
export const reviewPath = (file: Pick<ReviewFile, "repo" | "path">): string => absolutePath({ path: file.repo }, file.path);

/** The first line a file's review changes, in the file as it is now; undefined with no hunks to go by (a binary file). */
export function firstChangedLine(file: Pick<ReviewFile, "hunks">): number | undefined {
  const hunk = file.hunks[0];
  if (!hunk) return undefined;
  const context = Math.max(0, hunk.lines.findIndex((line) => lineKind(line) !== "ctx"));
  // Lines removed from the end leave nothing at their own place: the last line that is left stands for them.
  return Math.max(1, hunk.new_start + Math.min(context, Math.max(0, hunk.new_lines - 1)));
}

/** Whether one path ends with the other, whatever the case and the separator: a cheap test before asking. */
function mayBeSame(a: string, b: string): boolean {
  const [one, other] = [a, b].map((path) => `/${path.replaceAll("\\", "/").toLowerCase()}`);
  return one.endsWith(other) || other.endsWith(one);
}

/**
 * The changed file that is the file at `path` (a full path), or null. Both are placed by Imperium
 * Core and compared there, so a repository reached through a link, or a folder inside another,
 * still matches.
 */
export async function changedFileAt(files: readonly ReviewFile[], path: string, resolver: LinkResolver): Promise<ReviewFile | null> {
  const likely = files.filter((file) => file.status !== "deleted" && mayBeSame(path, file.path));
  if (likely.length === 0) return null;
  const wanted = await resolver.resolveNow(path);
  if (wanted.kind !== "file") return null;
  for (const file of likely) {
    const found = await resolver.resolveNow(reviewPath(file));
    if (found.kind === "file" && found.root === wanted.root && found.path === wanted.path) return file;
  }
  return null;
}
