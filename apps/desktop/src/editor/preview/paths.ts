// Paths in a Markdown file, resolved against the file's own folder inside its root, before any call
// to Imperium Core. A path is refused when it is absolute (a leading slash or backslash, a drive, a
// scheme), spells a dot or separator with a percent escape (`%2e%2e`, `%2f`, `%5c`), uses a
// backslash, holds a control character, or climbs out of the root. Pure: tested by
// test/markdownPreview.test.ts.

export type Resolved = { ok: true; path: string } | { ok: false; reason: string; outside?: boolean };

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
    if (part === "..") {
      if (parts.length === 0) return { ok: false, reason: "The path leads outside this folder.", outside: true };
      parts.pop();
      continue;
    }
    parts.push(part);
  }
  if (parts.length === 0) return { ok: false, reason: "The path names the folder, not a file." };
  return { ok: true, path: parts.join("/") };
}

/**
 * For a path that climbs out of the root: the absolute path it names, from the root's own path, so
 * Imperium Core can say (`files.locate`) whether it is inside another folder of the session.
 * Null when the target is refused for any other reason.
 */
export function absoluteOutside(rootPath: string, file: string, target: string): string | null {
  if (/^[\\/]/.test(target) || /^[a-z]:/i.test(target) || /%(2e|2f|5c|00)/i.test(target) || target.includes("\\")) return null;
  let decoded: string;
  try {
    decoded = decodeURIComponent(target);
  } catch {
    return null;
  }
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f]/.test(decoded)) return null;
  const separator = rootPath.includes("\\") && !rootPath.includes("/") ? "\\" : "/";
  const base = rootPath.replace(/[\\/]+$/, "").split(/[\\/]/);
  const parts = [...base, ...folderOf(file).split("/").filter((part) => part !== "")];
  // Never above the file system's own root: `/` (an empty first part) or a drive.
  const floor = base[0] === "" ? 2 : 1;
  for (const part of decoded.split("/")) {
    if (part === "" || part === ".") continue;
    if (part === "..") {
      if (parts.length <= floor) return null;
      parts.pop();
      continue;
    }
    parts.push(part);
  }
  return parts.join(separator);
}

/** Whether a file name is Markdown the preview shows. */
export function isMarkdownName(name: string): boolean {
  return /\.(md|markdown)$/i.test(name);
}

/** The largest file the preview renders; above it the source shows alone. */
export const PREVIEW_MAX_BYTES = 1024 * 1024;
