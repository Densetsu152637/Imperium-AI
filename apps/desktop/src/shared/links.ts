// What a link in content the app did not write (a Markdown file, an agent's text) may do. Every
// address passes react-markdown's `defaultUrlTransform` (which empties `javascript:`, `vbscript:`,
// `data:` and any scheme it does not know), then `classifyLink` sorts it: an anchor in the same
// document, a path relative to the document, a web address that opens only after the user
// confirms it (`ExternalLink`, shown in full with the host in punycode), or a link that does not
// open, with the reason. Mail links do not open: the native opener hands only http and https
// addresses to the system. Nothing here navigates; the caller acts on the result.

import { defaultUrlTransform } from "react-markdown";

export type ExternalLink = {
  /** The exact address handed to the opener: the parsed URL, its host in punycode. */
  href: string;
  /** `https:` or `http:`. */
  scheme: "http:" | "https:";
  /** The host as the opener will see it (punycode for an international name). */
  host: string;
};

export type LinkTarget =
  | { kind: "anchor"; fragment: string }
  | { kind: "relative"; path: string; fragment: string }
  | { kind: "external"; link: ExternalLink }
  | { kind: "blocked"; reason: string };

/** The schemes that may leave the app, after a confirmation. */
const EXTERNAL = new Set(["http:", "https:"]);
const SCHEME = /^([a-z][a-z0-9+.-]*):/i;

/**
 * The address as a browser would read it: tabs and line breaks anywhere are dropped, and spaces and
 * control characters at either end trimmed (the WHATWG URL parser does both), so `java\tscript:`
 * and ` javascript:` are judged as the browser would run them.
 */
export function normaliseAddress(raw: string): string {
  // eslint-disable-next-line no-control-regex
  return raw.replace(/[\t\n\r]/g, "").replace(/^[\u0000- ]+|[\u0000- ]+$/g, "");
}

/** Sorts one link's address (the Markdown parser has already decoded its entities). */
export function classifyLink(raw: string): LinkTarget {
  const address = normaliseAddress(raw);
  if (address === "") return { kind: "blocked", reason: "This link has no address." };
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f]/.test(address)) return { kind: "blocked", reason: "This link's address holds control characters, so it does not open." };
  const safe = defaultUrlTransform(address);
  if (safe === "") return { kind: "blocked", reason: `Links of this kind (${schemeOf(address)}) do not open from a preview.` };
  if (safe.startsWith("#")) return { kind: "anchor", fragment: safe.slice(1) };
  const scheme = SCHEME.exec(safe);
  if (scheme) {
    const name = `${scheme[1].toLowerCase()}:`;
    if (name === "mailto:") return { kind: "blocked", reason: "Mail links do not open from Imperium. Copy the address from the source instead." };
    if (!EXTERNAL.has(name)) return { kind: "blocked", reason: `Links of this kind (${name}) do not open from a preview.` };
    let url: URL;
    try {
      url = new URL(safe);
    } catch {
      return { kind: "blocked", reason: "This address is not valid." };
    }
    if (url.hostname === "") return { kind: "blocked", reason: "This address has no host." };
    return { kind: "external", link: { href: url.href, scheme: url.protocol as ExternalLink["scheme"], host: url.host } };
  }
  if (safe.startsWith("//") || safe.startsWith("\\\\")) return { kind: "blocked", reason: "Addresses without a scheme do not open from a preview." };
  const hash = safe.indexOf("#");
  const beforeHash = hash < 0 ? safe : safe.slice(0, hash);
  const query = beforeHash.indexOf("?");
  const path = query < 0 ? beforeHash : beforeHash.slice(0, query);
  const fragment = hash < 0 ? "" : safe.slice(hash + 1);
  if (path === "") return fragment === "" ? { kind: "blocked", reason: "This link has no address." } : { kind: "anchor", fragment };
  return { kind: "relative", path, fragment };
}

/** The scheme of an address for a message, or "no scheme". */
function schemeOf(address: string): string {
  const match = SCHEME.exec(address);
  return match ? `${match[1].toLowerCase()}:` : "no scheme";
}
