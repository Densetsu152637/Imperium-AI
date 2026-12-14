// Paths in a Markdown file, resolved against the file's own folder inside its root, before any call
// to Imperium Core. A path is refused when it is absolute (a leading slash or backslash, a drive, a
// scheme), spells a dot or separator with a percent escape (`%2e%2e`, `%2f`, `%5c`), uses a
// backslash, holds a control character, has a colon in any part (a drive such as `x/../C:/w`), or
// climbs out of the root. A refused link is shown as text: nothing outside the file's root is ever
// sent to Imperium Core, so a crafted link cannot make it reach a network share. Pure: tested by
// test/markdownPreview.test.ts.

import { classifyLink, type ExternalLink } from "../../shared/links.ts";

export type Resolved = { ok: true; path: string } | { ok: false; reason: string };

/** The folder part of a root-relative path (`docs/a.md` → `docs`; `a.md` → ``). */
export function folderOf(path: string): string {
  const slash = path.lastIndexOf("/");
  return slash < 0 ? "" : path.slice(0, slash);
}

/**
 * Resolves `target` (as written in the file) against `file` (the Markdown file's path relative to
 * its root, `/` between folders) and returns the root-relative path, or why it is refused.
 */
export function resolveInRoot(file: string, target: string): Resolved {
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
  const parts = folderOf(file).split("/").filter((part) => part !== "");
  for (const part of decoded.split("/")) {
    if (part === "" || part === ".") continue;
    if (part.includes(":")) return { ok: false, reason: "A drive or stream name in a path is not followed." };
    if (part === "..") {
      if (parts.length === 0) return { ok: false, reason: "The path leads outside this session folder, so it does not open." };
      parts.pop();
      continue;
    }
    parts.push(part);
  }
  if (parts.length === 0) return { ok: false, reason: "The path names the folder, not a file." };
  return { ok: true, path: parts.join("/") };
}

/** What a link in a preview does: scroll to an anchor, open a file of the same root, confirm a web address, or nothing. */
export type PreviewLinkAction =
  | { kind: "anchor"; fragment: string }
  | { kind: "file"; path: string }
  | { kind: "external"; link: ExternalLink }
  | { kind: "blocked"; reason: string };

/** Decides a link's action from its address and the Markdown file's root-relative path, before rendering. */
export function previewLink(file: string, href: string): PreviewLinkAction {
  const target = classifyLink(href);
  if (target.kind !== "relative") return target;
  const resolved = resolveInRoot(file, target.path);
  return resolved.ok ? { kind: "file", path: resolved.path } : { kind: "blocked", reason: resolved.reason };
}

/** Whether a file name is Markdown the preview shows. */
export function isMarkdownName(name: string): boolean {
  return /\.(md|markdown)$/i.test(name);
}

/** The largest file the preview renders; above it the source shows alone. */
export const PREVIEW_MAX_BYTES = 1024 * 1024;
