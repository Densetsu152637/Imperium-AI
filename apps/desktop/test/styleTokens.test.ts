// Style guards (docs/07-desktop-ui.md, Theming): no stylesheet except packages/ui/src/styles/tokens.css spells out a
// literal colour, font size, font weight, radius, shadow, duration, z-index, blur, opacity or letter-spacing; no custom property is
// set on the root outside tokens.css; every custom property that is read is defined; and no component
// uses a native <select>. Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { join, relative } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { tokenFiles } from "./tokensSource.ts";

const srcDir = fileURLToPath(new URL("../src", import.meta.url));
// The shared package holds the tokens and the command palette's rules: the guards cover it too.
const uiSrcDir = fileURLToPath(new URL("../../../packages/ui/src", import.meta.url));
/** The token files: tokens.css and the parts it imports (styles/tokens/). Only they may spell values out. */
const TOKEN_FILES = new Set(tokenFiles());
const isTokenFile = (file: string): boolean => TOKEN_FILES.has(file);

function files(dir: string, ext: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) =>
    entry.isDirectory() ? files(join(dir, entry.name), ext) : entry.name.endsWith(ext) ? [join(dir, entry.name)] : [],
  );
}
const rel = (file: string) => relative(file.startsWith(uiSrcDir) ? join(uiSrcDir, "..", "..") : srcDir, file).replaceAll("\\", "/");
/** Every file of an extension in the desktop's sources and the shared package's. */
const all = (ext: string) => [...files(srcDir, ext), ...files(uiSrcDir, ext)];

// ---- counting -----------------------------------------------------------------------------------

const CATEGORIES = ["colour", "font-size", "font-weight", "radius", "shadow", "duration", "z-index", "blur", "opacity", "letter-spacing"] as const;
type Category = (typeof CATEGORIES)[number];
type Counts = Record<Category, number>;

const NAMED_COLOURS =
  "aliceblue antiquewhite aqua aquamarine azure beige bisque black blanchedalmond blue blueviolet brown burlywood cadetblue chartreuse chocolate coral cornflowerblue cornsilk crimson cyan darkblue darkcyan darkgoldenrod darkgray darkgreen darkgrey darkkhaki darkmagenta darkolivegreen darkorange darkorchid darkred darksalmon darkseagreen darkslateblue darkslategray darkslategrey darkturquoise darkviolet deeppink deepskyblue dimgray dimgrey dodgerblue firebrick floralwhite forestgreen fuchsia gainsboro ghostwhite gold goldenrod gray green greenyellow grey honeydew hotpink indianred indigo ivory khaki lavender lavenderblush lawngreen lemonchiffon lightblue lightcoral lightcyan lightgoldenrodyellow lightgray lightgreen lightgrey lightpink lightsalmon lightseagreen lightskyblue lightslategray lightslategrey lightsteelblue lightyellow lime limegreen linen magenta maroon mediumaquamarine mediumblue mediumorchid mediumpurple mediumseagreen mediumslateblue mediumspringgreen mediumturquoise mediumvioletred midnightblue mintcream mistyrose moccasin navajowhite navy oldlace olive olivedrab orange orangered orchid palegoldenrod palegreen paleturquoise palevioletred papayawhip peachpuff peru pink plum powderblue purple rebeccapurple red rosybrown royalblue saddlebrown salmon sandybrown seagreen seashell sienna silver skyblue slateblue slategray slategrey snow springgreen steelblue tan teal thistle tomato turquoise violet wheat white whitesmoke yellow yellowgreen".split(
    " ",
  );
// `transparent`, `currentColor` and `inherit` are not in the list, so they are allowed.
const NAMED_COLOUR = new RegExp(`(?<![-\\w#.$@])(?:${NAMED_COLOURS.join("|")})(?![-\\w(])`, "gi");
const COLOUR_FUNCTION = /\b(?:rgb|rgba|hsl|hsla|hwb|lab|lch|oklab|oklch)\(/gi;
const HEX_COLOUR = /#[0-9a-fA-F]{3,8}\b/g;
const DURATION = /(?<![\w.-])\d*\.?\d+m?s\b/g;
const NOT_A_VALUE = new Set(["none", "inherit", "initial", "unset", "revert", "0"]);

/** Every `property: value` in a stylesheet, comments and string contents removed. */
function declarations(css: string): [string, string][] {
  const text = css.replace(/\/\*[\s\S]*?\*\//g, "").replace(/"(?:[^"\\\n]|\\.)*"|'(?:[^'\\\n]|\\.)*'/g, '""');
  return [...text.matchAll(/([-\w]+)\s*:\s*([^;{}]+?)\s*(?:;|(?=\}))/g)].map((match) => [match[1].toLowerCase(), match[2].trim()]);
}

/**
 * What a stylesheet still spells out instead of reading from a token:
 * colour: hex, rgb(), hsl() and named colours;
 * font-size: a value that is not var(--fs-*), inherit, or an em or % length;
 * font-weight: a value that is not var(--fw-*) or inherit (numbers and normal or bold);
 * radius and shadow: a border-radius or box-shadow with no var(--…) in it (none, inherit and 0 are free);
 * duration: a literal time in transition or animation; z-index: a value that is not var(--z-*) or auto;
 * blur: a blur() whose radius is not var(--glass-blur-*), in any property (filter, backdrop-filter);
 * opacity: a value that is not 0, 1, inherit or var(--opacity-*);
 * letter-spacing: a value that is not normal, 0, inherit or var(--tracking-*).
 */
function count(css: string): Counts {
  const counts = Object.fromEntries(CATEGORIES.map((category) => [category, 0])) as Counts;
  for (const [property, value] of declarations(css)) {
    if (property !== "content") counts.colour += (value.match(NAMED_COLOUR) ?? []).length;
    counts.colour += (value.match(HEX_COLOUR) ?? []).length + (value.match(COLOUR_FUNCTION) ?? []).length;
    if (property === "font-size" && !/^var\(--fs-[\w-]+\)$/.test(value) && value !== "inherit" && !/^[\d.]+(em|%)$/.test(value)) counts["font-size"]++;
    if (property === "font-weight" && !/^var\(--fw-[\w-]+\)$/.test(value) && value !== "inherit") counts["font-weight"]++;
    if (/^border(-[a-z]+)*-radius$/.test(property) && !value.includes("var(--") && !NOT_A_VALUE.has(value)) counts.radius++;
    if (property === "box-shadow" && !value.includes("var(--") && !NOT_A_VALUE.has(value)) counts.shadow++;
    if (/^(transition|animation)(-duration|-delay)?$/.test(property)) counts.duration += (value.match(DURATION) ?? []).length;
    if (property === "z-index" && !/^var\(--z-[\w-]+\)$/.test(value) && value !== "auto" && value !== "inherit") counts["z-index"]++;
    counts.blur += [...value.matchAll(/\bblur\(([^()]*(?:\([^()]*\))?[^()]*)\)/g)].filter((match) => !/^\s*var\(--glass-blur-[\w-]+\)\s*$/.test(match[1])).length;
    if (property === "opacity" && !/^var\(--opacity-[\w-]+\)$/.test(value) && !["0", "1", "inherit"].includes(value)) counts.opacity++;
    if (property === "letter-spacing" && !/^var\(--tracking-[\w-]+\)$/.test(value) && !["normal", "0", "inherit"].includes(value)) counts["letter-spacing"]++;
  }
  return counts;
}

test("the counter reads colours, sizes, weights, radii, shadows, durations and z-indexes", () => {
  const css = `/* #fff red */
    .a { color: #fff; background: rgb(0 0 0 / 0.5); border: 1px solid white; content: "red"; }
    .b { color: transparent; background: currentColor; border-color: inherit; fill: var(--accent); }
    .c { font-size: 0.8rem; font-weight: 600; border-radius: 6px; box-shadow: 0 1px 2px rgb(0 0 0 / 0.3); }
    .d { font-size: var(--fs-md); font-weight: var(--fw-medium); border-radius: var(--radius); box-shadow: var(--elev-1); }
    .e { font-size: 1.2em; font-size: 90%; font-size: inherit; border-radius: 0; box-shadow: none; }
    .f { transition: opacity 120ms ease, color var(--fast) var(--ease); animation: spin 0.9s linear infinite; z-index: 5; }
    .g { transition: opacity var(--dur-fast); z-index: var(--z-overlay); }
    @media (hover: none) { .h { z-index: auto; } }
    .i { backdrop-filter: blur(12px); filter: blur(calc(2 * 3px)) saturate(1.2); opacity: 0.5; letter-spacing: 0.16em; }
    .j { backdrop-filter: blur(var(--glass-blur-3)); -webkit-backdrop-filter: none; opacity: var(--opacity-rest); letter-spacing: var(--tracking-caps); }
    .k { opacity: 0; opacity: 1; letter-spacing: normal; }`;
  assert.deepEqual(count(css), { colour: 4, "font-size": 1, "font-weight": 1, radius: 1, shadow: 1, duration: 2, "z-index": 1, blur: 2, opacity: 1, "letter-spacing": 1 });
});

const ZERO = Object.fromEntries(CATEGORIES.map((category) => [category, 0])) as Counts;

test("every stylesheet except tokens.css reads its colours, sizes, weights, radii, shadows, durations and layers from tokens", () => {
  const sheets = all(".css").filter((file) => !isTokenFile(file));
  assert.ok(sheets.length > 1, "no stylesheets found");
  const problems: string[] = [];
  for (const file of sheets) {
    const actual = count(readFileSync(file, "utf8"));
    for (const category of CATEGORIES) {
      if (actual[category] > ZERO[category]) problems.push(`${rel(file)}: ${actual[category]} literal ${category} value(s): use a token from packages/ui/src/styles/tokens.css`);
    }
  }
  assert.deepEqual(problems, []);
});

test("custom properties are set on the root only in tokens.css", () => {
  const problems: string[] = [];
  for (const file of all(".css").filter((file) => !isTokenFile(file))) {
    const css = readFileSync(file, "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
    for (const rule of css.matchAll(/(?:^|[}\s{])((?::root|html)[^{,]*(?:,[^{]*)?)\{([^{}]*)\}/g)) {
      const names = [...rule[2].matchAll(/(--[\w-]+)\s*:/g)].map((match) => match[1]);
      if (names.length) problems.push(`${rel(file)}: ${rule[1].trim()} sets ${names.join(", ")}: define root tokens in packages/ui/src/styles/tokens.css`);
    }
  }
  assert.deepEqual(problems, []);
});

// ---- the graphite and cyan look is gone ----------------------------------------------------------

test("the old graphite background is nowhere, and the old cyan only as the cyan accent's own fill", () => {
  const desktop = fileURLToPath(new URL("..", import.meta.url));
  const sources = [
    ...all(".css"),
    ...all(".ts"),
    ...all(".tsx"),
    ...files(join(desktop, "public"), ""),
    join(desktop, "index.html"),
    join(desktop, "src-tauri", "tauri.conf.json"),
    join(desktop, "src-tauri", "src", "main.rs"),
  ];
  const problems: string[] = [];
  for (const file of sources) {
    const text = readFileSync(file, "utf8").toLowerCase();
    if (text.includes("#0b0c0e") || text.includes("0x0b, 0x0c, 0x0e")) problems.push(`${rel(file)}: the old background`);
    const cyan = text.split("#1fb2c8").length - 1;
    // Cyan stays a choice: its fill in the token file, and its swatch in the accent table.
    const allowed = isTokenFile(file) || file === join(srcDir, "settings", "settings.ts") ? 1 : 0;
    if (cyan > allowed) problems.push(`${rel(file)}: ${cyan} use(s) of the old cyan, ${allowed} allowed`);
  }
  assert.deepEqual(problems, []);
  // White is the default accent the app starts with.
  assert.match(readFileSync(join(srcDir, "settings", "settings.ts"), "utf8"), /\baccent: "white",/);
});

// ---- custom properties that are read must be defined ---------------------------------------------

/** Set from TypeScript, not CSS: the style attribute of a row (`--branch-depth`, `--swatch`), a meter's fill (`--meter-fill`, `Meter`) and the root element (`--font-prose`). */
const SET_FROM_TSX = ["--branch-depth", "--swatch", "--swatch-fill", "--slider-safe", "--meter-fill", "--font-prose"];
/** Read but never defined, with a fallback that is not a token: it resolves to transparent today. The stage that defines it removes the entry. */
const KNOWN_UNDEFINED: string[] = [];

function reads(css: string): { name: string; fallback: string | undefined }[] {
  const text = css.replace(/\/\*[\s\S]*?\*\//g, "");
  return [...text.matchAll(/var\(\s*(--[\w-]+)\s*(?:,((?:[^()]|\([^()]*\))*))?\)/g)].map((match) => ({ name: match[1], fallback: match[2]?.trim() }));
}

test("every var(--name) read in CSS is defined, set from TSX, or falls back to a token", () => {
  const sheets = all(".css").map((file) => [file, readFileSync(file, "utf8")] as const);
  const defined = new Set(sheets.flatMap(([, css]) => declarations(css).map(([property]) => property).filter((property) => property.startsWith("--"))));
  const sources = [...all(".ts"), ...all(".tsx")].map((file) => readFileSync(file, "utf8")).join("\n");
  for (const name of SET_FROM_TSX) assert.ok(sources.includes(name), `${name} is no longer set from TypeScript: drop it from SET_FROM_TSX`);
  const known = new Set<string>();
  const problems: string[] = [];
  for (const [file, css] of sheets) {
    for (const { name, fallback } of reads(css)) {
      if (defined.has(name) || SET_FROM_TSX.includes(name)) continue;
      const token = /^var\(\s*(--[\w-]+)\s*\)$/.exec(fallback ?? "")?.[1];
      if (token && defined.has(token)) continue;
      if (KNOWN_UNDEFINED.includes(name)) { known.add(name); continue; }
      problems.push(`${rel(file)}: var(${name}) is read but never defined`);
    }
  }
  for (const name of KNOWN_UNDEFINED) assert.ok(known.has(name), `${name} is defined or no longer read: drop it from KNOWN_UNDEFINED`);
  assert.deepEqual(problems, []);
});

// ---- no new native <select> ----------------------------------------------------------------------

test("no component uses a native <select>: the shared Select is the one implementation", () => {
  const problems: string[] = [];
  for (const file of all(".tsx")) {
    const selects = (readFileSync(file, "utf8").match(/<select/g) ?? []).length;
    if (selects > 0) problems.push(`${rel(file)}: ${selects} native <select>`);
  }
  assert.deepEqual(problems, []);
});
