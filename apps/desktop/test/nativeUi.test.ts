// Goal 4 of the UI touch-up (docs/22, Component reuse): no native dialogs and no information that
// only a native `title` carries. Two source scans over the desktop's sources and the shared
// package: (1) no `window.alert`, `window.confirm` or `window.prompt` (failures are toasts,
// questions are a ConfirmDialog); (2) no `title` attribute on a plain HTML element in JSX (use
// `Tooltip`, `InfoTip` or visible text). The `title` attributes still in views that a later stage
// of the plan restyles are counted in KNOWN_TITLES: a file may only lose them, and a count that is
// too high fails too, so the list shrinks as the stages land. Run with `pnpm test`.

import assert from "node:assert/strict";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join, relative } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../../..", import.meta.url));
const DIRS = ["apps/desktop/src", "packages/ui/src", "apps/phone/src"].map((dir) => join(root, dir)).filter(existsSync);

function files(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) =>
    entry.isDirectory() ? files(join(dir, entry.name)) : /\.(tsx?|mjs|js)$/.test(entry.name) ? [join(dir, entry.name)] : [],
  );
}
const sources = DIRS.flatMap(files).map((file) => ({ file: relative(root, file).replaceAll("\\", "/"), text: readFileSync(file, "utf8") }));

/** The source with comments blanked out (same length, so offsets still line up). */
function withoutComments(text: string): string {
  return text.replace(/\/\*[\s\S]*?\*\/|(?<![:"'`\\])\/\/[^\n]*/g, (comment) => comment.replace(/[^\n]/g, " "));
}

// ---- (1) native dialogs --------------------------------------------------------------------------

/** Calls of the browser's blocking dialogs in `text`. */
export function nativeDialogCalls(text: string): string[] {
  const code = withoutComments(text);
  const found = [...code.matchAll(/\b(?:window|globalThis|self)\s*\.\s*(alert|confirm|prompt)\s*\(/g)].map((match) => match[0]);
  // A bare alert( or prompt( is the global one; a bare confirm( is allowed only where the file binds
  // its own `confirm` (the useConfirm hook's).
  found.push(...[...code.matchAll(/(?<![\w.$]\s*)(alert|prompt)\s*\(/g)].map((match) => match[0]));
  const ownConfirm = /\bconfirm\s*\]\s*=|\b(?:const|let|function)\s+confirm\b|[,(]\s*confirm\s*[,):]/.test(code);
  if (!ownConfirm) found.push(...[...code.matchAll(/(?<![\w.$]\s*)confirm\s*\(/g)].map((match) => match[0]));
  return found;
}

test("the scan finds the blocking dialogs, and not a hook named confirm", () => {
  assert.deepEqual(nativeDialogCalls("window.alert(x); window . confirm(y)"), ["window.alert(", "window . confirm("]);
  assert.deepEqual(nativeDialogCalls("if (confirm('sure?')) go();"), ["confirm("]);
  assert.deepEqual(nativeDialogCalls("const [dialog, confirm] = useConfirm(); confirm({ title });"), []);
  assert.deepEqual(nativeDialogCalls("// window.alert(x) in a comment\nlog.alert(x)"), []);
});

/**
 * Native dialogs still called, each with the stage of the UI plan that replaces it; a file may only
 * lose them. A browser build has no native file picker, so it asks for a path with window.prompt.
 */
// `daemon/` is in none of the plan's path sub-areas, so its exception falls to the close-out stage.
const KNOWN_DIALOGS: Record<string, { count: number; stage: string; what: string }> = {
  "apps/desktop/src/daemon/connection.ts": { count: 2, stage: "UIX/8", what: "pickFolder and pickFile ask for a path with window.prompt in a browser build" },
};

test("no source calls window.alert, window.confirm or window.prompt (the known ones only shrink)", () => {
  const problems: string[] = [];
  for (const { file, text } of sources) {
    const calls = nativeDialogCalls(text);
    const known = KNOWN_DIALOGS[file]?.count ?? 0;
    if (calls.length > known) problems.push(`${file}: ${calls.join(", ")} (${known} known); use a toast or ConfirmDialog`);
    if (calls.length < known) problems.push(`${file}: ${calls.length} native dialogs now, ${known} known; lower its count in KNOWN_DIALOGS`);
  }
  for (const file of Object.keys(KNOWN_DIALOGS)) if (!sources.some((source) => source.file === file)) problems.push(`${file} is gone: drop it from KNOWN_DIALOGS`);
  assert.deepEqual(problems, []);
});

// ---- (2) native titles ---------------------------------------------------------------------------

/**
 * The plain HTML elements in `text` that get a `title` attribute: for each `title=` outside braces,
 * the nearest JSX tag that opens before it. An element whose name starts with a capital letter is a
 * component, whose `title` prop is its own (a dialog's heading, a badge's tooltip). An iframe's
 * `title` is its accessible name, not hidden information, so it is not counted.
 */
export function nativeTitles(text: string): string[] {
  const code = withoutComments(text);
  const found: string[] = [];
  for (const match of code.matchAll(/(?<![\w.$-])title=/g)) {
    // Walk back to the tag this attribute belongs to, skipping attribute values in braces.
    let depth = 0;
    for (let at = match.index - 1; at >= 0; at--) {
      const char = code[at];
      if (char === "}") depth++;
      else if (char === "{") {
        if (depth === 0) break; // inside an expression, not an attribute list
        depth--;
      } else if (depth === 0 && char === ">") break; // past the end of an earlier tag
      else if (depth === 0 && char === "<") {
        const name = /^<([A-Za-z][\w.-]*)/.exec(code.slice(at))?.[1];
        if (name && /^[a-z]/.test(name) && name !== "iframe") found.push(name);
        break;
      }
    }
  }
  return found;
}

test("the scan finds title on plain elements only", () => {
  assert.deepEqual(nativeTitles('<span className="x" title={`a ${b}`}>t</span>'), ["span"]);
  assert.deepEqual(nativeTitles("<button\n  onClick={() => go(a > b)}\n  title={label}\n>"), ["button"]);
  assert.deepEqual(nativeTitles('<Dialog title="Settings" /><Badge title={why}>x</Badge>'), []);
  assert.deepEqual(nativeTitles("const item = { title: 'x' }; f({ title })"), []);
  assert.deepEqual(nativeTitles('<iframe title="Mod: clock" src={url} />'), []);
});

/** Where the plain `title` attributes are still kept, and the stage of the UI plan that removes them. */
const KNOWN_TITLES: Record<string, { count: number; stage: string }> = JSON.parse(
  readFileSync(new URL("./nativeTitles.known.json", import.meta.url), "utf8"),
);

test("no plain element carries information only in a title (the known ones only shrink)", () => {
  const counts = new Map<string, number>();
  for (const { file, text } of sources) {
    const count = nativeTitles(text).length;
    if (count > 0) counts.set(file, count);
  }
  const problems: string[] = [];
  for (const [file, count] of counts) {
    const known = KNOWN_TITLES[file]?.count ?? 0;
    if (count > known) problems.push(`${file}: ${count} title attributes, ${known} known; use Tooltip, InfoTip or visible text`);
  }
  for (const [file, known] of Object.entries(KNOWN_TITLES)) {
    const count = counts.get(file) ?? 0;
    if (count < known.count) problems.push(`${file}: ${count} title attributes now, ${known.count} known; lower its count in nativeTitles.known.json`);
  }
  assert.deepEqual(problems, []);
});

test("the shared package and the files UIX/2 owns have no native title at all", () => {
  const owned = Object.keys(KNOWN_TITLES).filter((file) => file.startsWith("packages/ui/") || /\/(shared\/FailureToasts\.tsx|components\/(ApiSection|WaitLine)\.tsx)$/.test(file));
  assert.deepEqual(owned, []);
});
