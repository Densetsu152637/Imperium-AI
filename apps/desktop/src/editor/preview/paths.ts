// Paths in a Markdown file, resolved against the file's own folder inside its root, before any call
// to Imperium Core. A path is refused when it is absolute (a leading slash or backslash, a drive, a
// scheme), spells a dot or separator with a percent escape (`%2e%2e`, `%2f`, `%5c`), uses a
// backslash, holds a control character, or has a colon in any part (a drive such as `x/../C:/w`).
// A link that climbs out of its root is followed only when, by spelling alone, it lands inside
// another folder of the session (`files.roots`); Imperium Core then places it (`files.locate`,
// which also refuses by spelling before any file system call). Anything else is shown as text and
// never sent, so a crafted link cannot make Imperium Core reach a network share. Pure: tested by
// test/markdownPreview.test.ts.

import { classifyLink, type ExternalLink } from "../../shared/links.ts";

export type Resolved = { ok: true; path: string } | { ok: false; reason: string; outside?: boolean };

/** The folder part of a root-relative path (`docs/a.md` → `docs`; `a.md` → ``). */
export function folderOf(path: string): string {
  const slash = path.lastIndexOf("/");
  return slash < 0 ? "" : path.slice(0, slash);
}

/** The parts of a relative target as written (decoded), or why it is refused. */
function targetParts(target: string, windows: boolean): { ok: true; parts: string[] } | { ok: false; reason: string } {
  if (target === "") return { ok: false, reason: "The path is empty." };
  if (/^[\\/]/.test(target) || /^[a-z]:/i.test(target) || /^[a-z][a-z0-9+.-]*:/i.test(target)) {
    return { ok: false, reason: "An absolute path is not followed." };
  }
  if (/%(2e|2f|5c|00)/i.test(target)) return { ok: false, reason: "An escaped dot or separator in a path is not followed." };
  if (target.includes("\\")) return { ok: false, reason: "A backslash in a path is not followed." };
  let decoded: string;
  try {
    decoded = decodeURIComponent(target);
  } catch {
    return { ok: false, reason: "The path is not valid." };
  }
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f]/.test(decoded)) return { ok: false, reason: "The path holds a control character." };
  const parts = decoded.split("/").filter((part) => part !== "" && part !== ".");
  if (parts.some((part) => part.includes(":"))) return { ok: false, reason: "A drive or stream name in a path is not followed." };
  // Windows drops trailing dots and spaces, so `.. ` or `...` may stand for `..` anywhere, and on
  // a Windows root `a.` is not the name it says; elsewhere `a.` is a name like any other.
  if (parts.some((part) => part !== ".." && /^[. ]+$/.test(part))) return { ok: false, reason: "A name made only of dots and spaces is not followed." };
  if (windows && parts.some((part) => part !== ".." && /[. ]$/.test(part))) return { ok: false, reason: "A name that ends in a dot or a space is not followed." };
  return { ok: true, parts };
}

/**
 * Resolves `target` (as written in the file) against `file` (the Markdown file's path relative to
 * its root, `/` between folders) and returns the root-relative path, or why it is refused
 * (`outside` when it only climbs out of the root).
 */
export function resolveInRoot(file: string, target: string, windows = true): Resolved {
  const checked = targetParts(target, windows);
  if (!checked.ok) return checked;
  const parts = folderOf(file).split("/").filter((part) => part !== "");
  for (const part of checked.parts) {
    if (part === "..") {
      if (parts.length === 0) return { ok: false, reason: "The path leads outside this session folder, so it does not open.", outside: true };
      parts.pop();
      continue;
    }
    parts.push(part);
  }
  if (parts.length === 0) return { ok: false, reason: "The path names the folder, not a file." };
  return { ok: true, path: parts.join("/") };
}

/** A folder of the session as `files.roots` gives it. */
export type SessionRoot = { index: number; path: string };

type Absolute = { prefix: string; separator: string; folded: boolean; parts: string[] };

/**
 * A root's path split into the part `..` can never climb past (a drive `C:`, a share
 * `\\server\share`, or `/`) and its folders; null for any other spelling (a verbatim `\\?\` path,
 * a relative one).
 */
export function splitRoot(path: string): Absolute | null {
  const unc = /^[\\/]{2}([^\\/?]+)[\\/]([^\\/]+)(?:[\\/]|$)/.exec(path);
  if (unc) {
    return { prefix: `\\\\${unc[1]}\\${unc[2]}`, separator: "\\", folded: true, parts: path.slice(unc[0].length).split(/[\\/]/).filter(Boolean) };
  }
  const drive = /^([a-zA-Z]:)[\\/]/.exec(path);
  if (drive) return { prefix: drive[1].toUpperCase(), separator: "\\", folded: true, parts: path.slice(3).split(/[\\/]/).filter(Boolean) };
  if (path.startsWith("/") && !path.startsWith("//")) return { prefix: "", separator: "/", folded: false, parts: path.split("/").filter(Boolean) };
  return null;
}

const sameName = (a: string, b: string, folded: boolean): boolean => (folded ? a.toLowerCase() === b.toLowerCase() : a === b);

/**
 * For a link that climbs out of its root: the absolute path it names, when by spelling alone that
 * lies inside another of the session's folders (never past the drive or share of its own root);
 * null otherwise, and then nothing is sent.
 */
export function crossRootTarget(roots: readonly SessionRoot[], root: number, file: string, target: string): string | null {
  const own = roots.find((candidate) => candidate.index === root);
  const base = own ? splitRoot(own.path) : null;
  if (!base) return null;
  const checked = targetParts(target, base.folded);
  if (!checked.ok) return null;
  const parts = [...base.parts, ...folderOf(file).split("/").filter(Boolean)];
  for (const part of checked.parts) {
    if (part === "..") {
      if (parts.length === 0) return null;
      parts.pop();
    } else parts.push(part);
  }
  const inside = roots.some((candidate) => {
    if (candidate.index === root) return false;
    const other = splitRoot(candidate.path);
    if (!other || !sameName(other.prefix, base.prefix, base.folded)) return false;
    return parts.length > other.parts.length && other.parts.every((name, index) => sameName(name, parts[index], base.folded));
  });
  if (!inside) return null;
  return base.prefix === "" ? `/${parts.join("/")}` : `${base.prefix}${base.separator}${parts.join(base.separator)}`;
}

/**
 * Whether a root follows Windows' naming (a drive or a share), where a name that ends in a dot or
 * a space is not what it says. True while the session's folders are not known, the stricter choice.
 */
export function windowsRoot(roots: readonly SessionRoot[], root: number): boolean {
  const own = roots.find((candidate) => candidate.index === root);
  if (!own) return true;
  const split = splitRoot(own.path);
  return split === null || split.folded;
}

/** What a link in a preview does: scroll to an anchor, open a file, ask where a path in another folder lies, confirm a web address, or nothing. */
export type PreviewLinkAction =
  | { kind: "anchor"; fragment: string }
  | { kind: "file"; path: string }
  | { kind: "locate"; absolute: string }
  | { kind: "external"; link: ExternalLink }
  | { kind: "blocked"; reason: string };

/** Decides a link's action from its address, the Markdown file (root and path) and the session's folders, before rendering. */
export function previewLink(file: { root: number; path: string }, href: string, roots: readonly SessionRoot[] = []): PreviewLinkAction {
  const target = classifyLink(href);
  if (target.kind !== "relative") return target;
  const resolved = resolveInRoot(file.path, target.path, windowsRoot(roots, file.root));
  if (resolved.ok) return { kind: "file", path: resolved.path };
  if (resolved.outside) {
    const absolute = crossRootTarget(roots, file.root, file.path, target.path);
    if (absolute !== null) return { kind: "locate", absolute };
  }
  return { kind: "blocked", reason: resolved.reason };
}

/** Whether a file name is Markdown the preview shows. */
export function isMarkdownName(name: string): boolean {
  return /\.(md|markdown)$/i.test(name);
}

/** The largest file the preview renders; above it the source shows alone. */
export const PREVIEW_MAX_BYTES = 1024 * 1024;
