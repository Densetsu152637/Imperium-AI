// What the terminal lets text from a shell do: open a link, name a tab, and take a paste. Terminal
// output is untrusted (a cloned repository, a remote server or an agent's file can print anything),
// so these rules are pure and tested (test/terminalPolicy.test.ts). OSC 8 links and plain-text
// links go through the one `classifyLink`; nothing opens without the user's confirmation.

import { splitPosition } from "../sessions/links.ts";

/** One of the session's folders, as `files.roots` lists it. */
export type LinkRoot = { index: number; path: string };

export type LinkVerdict =
  | { kind: "web"; address: string; host: string; punycode: boolean; text: string | null }
  | { kind: "file"; address: string; root: number; path: string; line?: number; column?: number; text: string | null }
  | { kind: "refused"; reason: string };

/** Control, format (direction and zero-width) and line separator characters. */
const HIDDEN = /[\p{Cc}\p{Cf}\u2028\u2029]/gu;
/** What may not stand in an address: hidden characters, white space, and the backslash parsers read as a slash. */
const DISGUISE = /[\p{Cc}\p{Cf}\s\\]/u;

const TITLE_LENGTH = 80;
const TEXT_LENGTH = 200;

/** `text` with hidden characters removed, at most `length` characters. */
const clean = (text: string, length: number): string => [...text.replace(HIDDEN, "")].slice(0, length).join("");

/** A title a shell set (OSC 0 or 2), made safe to show as text. */
export const cleanTitle = (title: string): string => clean(title, TITLE_LENGTH).trim();

/** An address as it is shown while the pointer is over its link. */
export const cleanAddress = (address: string): string => clean(address, TEXT_LENGTH);

const refused = (reason: string): LinkVerdict => ({ kind: "refused", reason });

const parse = (address: string): URL | null => (URL.canParse(address) ? new URL(address) : null);

const decode = (text: string): string | null => {
  try {
    return decodeURIComponent(text);
  } catch {
    return null;
  }
};

const slashed = (path: string): string => path.replaceAll("\\", "/").replace(/\/+$/, "");

/** The root that holds `path` (the deepest one), and the path below it. */
function inRoots(path: string, roots: readonly LinkRoot[]): { root: number; path: string } | null {
  // A drive letter marks a Windows path, whose names ignore case.
  const fold = (text: string) => (/^[A-Za-z]:/.test(text) ? text.toLowerCase() : text);
  const holding = roots
    .map((root) => ({ index: root.index, base: slashed(root.path) }))
    .filter(({ base }) => base !== "" && (fold(path) === fold(base) || fold(path).startsWith(`${fold(base)}/`)))
    .sort((a, b) => b.base.length - a.base.length)[0];
  return holding ? { root: holding.index, path: path.slice(holding.base.length + 1) } : null;
}

function fileLink(url: URL, address: string, text: string | null, roots: readonly LinkRoot[]): LinkVerdict {
  if (url.host !== "" && url.host !== "localhost") return refused("A file on another computer is not opened.");
  const decoded = decode(url.pathname);
  if (decoded === null || decoded.includes("\\") || DISGUISE.test(decoded.replaceAll(" ", ""))) {
    return refused("The file address holds characters that can disguise where it goes.");
  }
  const { path: written, ...position } = splitPosition(decoded.replace(/^\/(?=[A-Za-z]:)/, ""));
  const path = slashed(written);
  if (path.split("/").some((part) => part === "." || part === "..")) return refused("The file address leaves its folder.");
  const held = inRoots(path, roots);
  return held ? { kind: "file", address, ...held, ...position, text } : refused("The file is outside the session's folders.");
}

/**
 * Whether a link may be opened, and what the confirmation shows. `visible` is the text the link
 * stands under; it is shown when it differs from the address. Only `http`, `https` and a `file:`
 * inside `roots` pass. The address returned is the one shown and the one opened.
 */
export function classifyLink(address: string, visible: string, roots: readonly LinkRoot[]): LinkVerdict {
  if (DISGUISE.test(address)) return refused("The address holds characters that can disguise where it goes.");
  const url = parse(address);
  if (!url) return refused("The address cannot be read.");
  const text = visible !== address ? clean(visible, TEXT_LENGTH) : null;
  if (url.protocol === "file:") return fileLink(url, address, text, roots);
  if (url.protocol !== "http:" && url.protocol !== "https:") return refused(`${url.protocol} links are not opened from a terminal.`);
  if (url.username !== "" || url.password !== "") return refused("The address carries a user name, which can disguise the site.");
  // The parser writes an internationalised host in punycode; an address that spells its host any
  // other way is shown, and opened, in the parser's form.
  const exact = address.toLowerCase().includes(url.host.toLowerCase()) ? address : url.href;
  const punycode = url.hostname.split(".").some((label) => label.startsWith("xn--"));
  return { kind: "web", address: exact, host: url.host, punycode, text };
}

/** Escape and the C1 controls: what could end a bracketed paste or start a sequence. */
const PASTE_CONTROLS = /[\u001b\u0080-\u009f]/g;

/**
 * A paste as it goes to the shell: escape and C1 controls stripped (so `ESC [201~` cannot end the
 * bracket early), and `confirm` set for more than one line when the shell has bracketed paste off,
 * where each line would run as it arrives.
 */
export function pastePlan(text: string, bracketed: boolean): { text: string; confirm: boolean } {
  const safe = text.replace(PASTE_CONTROLS, "");
  return { text: safe, confirm: !bracketed && /[\r\n]/.test(safe) };
}
