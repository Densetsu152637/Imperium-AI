// The loading screen's removal logic and fallback (src/shared/boot.ts). Run with `pnpm test`.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInNewContext } from "node:vm";

import {
  afterPaint,
  BOOT_BACKGROUND,
  bootPalettes,
  bootTheme,
  FADE_MS,
  FALLBACK_MS,
  PALETTE_KEYS,
  rememberPalettes,
  rememberTheme,
  startSplash,
  THEME_KEY,
  type SplashParts,
  type SplashTimers,
} from "../src/shared/boot.ts";
import { DARK_PALETTES, DEFAULT_PALETTES, LIGHT_PALETTES } from "../src/settings/palettes.ts";

function fixture() {
  const timers: { id: number; ms: number; run: () => void; live: boolean }[] = [];
  const clock: SplashTimers = {
    after(ms, run) {
      const timer = { id: timers.length, ms, run, live: true };
      timers.push(timer);
      return timer.id;
    },
    cancel(handle) {
      const timer = timers[handle as number];
      if (timer) timer.live = false;
    },
  };
  const state = { removed: 0, busy: true };
  const parts: SplashParts = {
    splash: { dataset: {}, remove: () => void state.removed++ },
    busy: { removeAttribute: () => void (state.busy = false) },
  };
  const fire = (ms: number) => {
    for (const timer of timers.filter((t) => t.live && t.ms === ms)) {
      timer.live = false;
      timer.run();
    }
  };
  return { clock, parts, state, fire, timers };
}

test("dismissing fades out, clears aria-busy, then removes the screen", () => {
  const { clock, parts, state, fire } = fixture();
  const dismiss = startSplash(parts, clock);
  dismiss();
  assert.equal(parts.splash?.dataset.state, "leaving");
  assert.equal(state.busy, false);
  assert.equal(state.removed, 0);
  fire(FADE_MS);
  assert.equal(state.removed, 1);
});

test("dismissing cancels the fallback and is idempotent", () => {
  const { clock, parts, state, fire, timers } = fixture();
  const dismiss = startSplash(parts, clock);
  dismiss();
  dismiss();
  fire(FALLBACK_MS);
  fire(FADE_MS);
  assert.equal(state.removed, 1);
  assert.equal(timers.filter((t) => t.ms === FADE_MS).length, 1);
});

test("the fallback removes the screen when the panels never report in", () => {
  const { clock, parts, state, fire } = fixture();
  startSplash(parts, clock);
  fire(FALLBACK_MS);
  assert.equal(parts.splash?.dataset.state, "leaving");
  assert.equal(state.busy, false);
  fire(FADE_MS);
  assert.equal(state.removed, 1);
});

test("a page without the loading screen still clears aria-busy", () => {
  const { clock, state } = fixture();
  startSplash({ splash: null, busy: { removeAttribute: () => void (state.busy = false) } }, clock)();
  assert.equal(state.busy, false);
});

test("afterPaint dismisses only on the second frame", () => {
  const frames: (() => void)[] = [];
  let dismissed = 0;
  afterPaint(
    () => void dismissed++,
    (run) => void frames.push(run),
  );
  assert.equal(frames.length, 1);
  frames.shift()?.();
  assert.equal(dismissed, 0);
  assert.equal(frames.length, 1);
  frames.shift()?.();
  assert.equal(dismissed, 1);
});

test("dismissing after the fallback has already fired is a no-op", () => {
  const { clock, parts, state, fire, timers } = fixture();
  const dismiss = startSplash(parts, clock);
  fire(FALLBACK_MS);
  dismiss();
  fire(FADE_MS);
  assert.equal(state.removed, 1);
  assert.equal(timers.filter((t) => t.ms === FADE_MS).length, 1);
});

test("every palette's background agrees across the CSS, TypeScript, and Rust copies, and the loading screen's accent is the palette's", () => {
  const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8").toLowerCase();
  const styles = read("../../../packages/ui/src/styles/tokens.css");
  const bootCss = read("../public/boot.css");
  const mainRs = read("../src-tauri/src/main.rs");
  const config = read("../src-tauri/tauri.conf.json");
  const escaped = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  /** A token's value in the first rule whose selector list ends with `selector`. */
  const token = (selector: string, name: string): string | undefined => new RegExp(`${escaped(selector)} \\{[^}]*${name}: (#[0-9a-f]{6})`).exec(styles)?.[1];
  /** The declarations of the boot.css rule with exactly this selector. */
  const bootRule = (selector: string): string => new RegExp(`(?:^|\\n)\\s*${escaped(selector)} \\{([^}]*)\\}`).exec(bootCss)?.[1] ?? "";
  const bytes = (hex: string) => [1, 3, 5].map((i) => `0x${hex.slice(i, i + 2)}`).join(", ");

  // The defaults: the theme's own block in tokens.css, and what boot.ts exports.
  assert.deepEqual(BOOT_BACKGROUND, { dark: DARK_PALETTES[DEFAULT_PALETTES.darkPalette].bg, light: LIGHT_PALETTES[DEFAULT_PALETTES.lightPalette].bg });
  assert.equal(token(":root", "--bg"), BOOT_BACKGROUND.dark);
  assert.equal(token(`:root[data-theme="light"]`, "--bg"), BOOT_BACKGROUND.light);
  // The window's first colour, before main.rs has read the settings, is the default dark one.
  assert.ok(config.includes(`"backgroundcolor": "${BOOT_BACKGROUND.dark}"`));

  for (const [name, { bg }] of Object.entries(DARK_PALETTES)) {
    const fallback = name === DEFAULT_PALETTES.darkPalette;
    assert.equal(token(fallback ? ":root" : `:root:where([data-dark="${name}"])`, "--bg"), bg, `tokens.css, dark ${name}`);
    assert.ok(bootRule(fallback ? ":root" : `:root[data-dark="${name}"]`).includes(`--boot-bg: ${bg}`), `boot.css, dark ${name}`);
    assert.ok(mainRs.includes(fallback ? `(false, _) => color(${bytes(bg)}, 0xff)` : `(false, some("${name}")) => color(${bytes(bg)}, 0xff)`), `main.rs, dark ${name}`);
  }
  for (const [name, { bg }] of Object.entries(LIGHT_PALETTES)) {
    const fallback = name === DEFAULT_PALETTES.lightPalette;
    const scope = fallback ? "" : `[data-light="${name}"]`;
    assert.equal(token(fallback ? `:root[data-theme="light"]` : `:root[data-theme="light"]:where([data-light="${name}"])`, "--bg"), bg, `tokens.css, light ${name}`);
    // The white accent inverts to the palette's ink; the loading screen's mark is drawn in it.
    const accent = token(fallback ? `:root[data-theme="light"][data-accent="white"]` : `:root[data-theme="light"][data-light="${name}"][data-accent="white"]`, "--accent");
    assert.ok(accent, `tokens.css, light ${name} accent`);
    // Both ways the page can be light: the remembered theme, and the system's before any is remembered.
    for (const selector of [`:root[data-theme="light"]${scope}`, `:root:not([data-theme])${scope}`]) {
      const rule = bootRule(selector);
      assert.ok(rule.includes(`--boot-bg: ${bg}`) && rule.includes(`--boot-accent: ${accent}`), `boot.css, ${selector}`);
    }
    assert.ok(mainRs.includes(fallback ? `(true, _) => color(${bytes(bg)}, 0xff)` : `(true, some("${name}")) => color(${bytes(bg)}, 0xff)`), `main.rs, light ${name}`);
  }
  assert.equal(token(":root[data-accent=\"white\"]", "--accent"), /:root \{ --boot-bg: #[0-9a-f]{6}; --boot-accent: (#[0-9a-f]{6})/.exec(bootCss)?.[1]);
});

test("the boot theme is the remembered one, else the system's", () => {
  assert.equal(bootTheme("light", false), "light");
  assert.equal(bootTheme("dark", true), "dark");
  assert.equal(bootTheme("system", true), "light");
  assert.equal(bootTheme(null, false), "dark");
});

// The remembered theme: public/boot.js (a plain script linked from index.html, which sets the theme
// before the first paint) and src/shared/boot.ts (which remembers it) must use the same storage key, or
// the first paint would ignore what the app saved.

const bootScript = readFileSync(new URL("../public/boot.js", import.meta.url), "utf8");

/** Runs boot.js as the page would, with a storage holding `stored`; returns the root attributes it set. */
function attributesWith(stored: Record<string, string>): Record<string, string> {
  const dataset: Record<string, string> = {};
  runInNewContext(bootScript, {
    localStorage: { getItem: (key: string) => stored[key] ?? null },
    document: { documentElement: { dataset } },
  });
  return dataset;
}

/** The theme boot.js set. */
const paintWith = (stored: Record<string, string>): string | undefined => attributesWith(stored).theme;

/** Runs `run` with a `localStorage` that writes into `stored`. */
function withStorage(stored: Record<string, string>, run: () => void): void {
  const original = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: { setItem: (key: string, value: string) => void (stored[key] = value), getItem: (key: string) => stored[key] ?? null },
  });
  try {
    run();
  } finally {
    if (original) Object.defineProperty(globalThis, "localStorage", original);
    else delete (globalThis as { localStorage?: unknown }).localStorage;
  }
}

test("boot.js reads the keys that boot.ts writes, and knows exactly the palettes of palettes.ts", () => {
  const keys = [...bootScript.matchAll(/getItem\(\s*"([^"]+)"\s*\)/g)].map((match) => match[1]);
  assert.deepEqual(keys, [THEME_KEY, PALETTE_KEYS.darkPalette, PALETTE_KEYS.lightPalette]);
  assert.equal(THEME_KEY, "imperium.theme");
  const lists = [...bootScript.matchAll(/\[((?:"[\w-]+",?\s*)+)\]\.indexOf/g)].map((match) => [...match[1].matchAll(/"([\w-]+)"/g)].map((name) => name[1]));
  assert.deepEqual(lists, [Object.keys(DARK_PALETTES), Object.keys(LIGHT_PALETTES)]);
});

test("the first paint wears the palettes rememberPalettes stored, and a name it does not know is left to the default", () => {
  const stored: Record<string, string> = {};
  withStorage(stored, () => {
    rememberTheme("light");
    rememberPalettes({ darkPalette: "ember", lightPalette: "peach" });
    assert.deepEqual(attributesWith(stored), { theme: "light", dark: "ember", light: "peach" });
    // What main.tsx then sets from the same keys, before the settings load.
    assert.deepEqual(bootPalettes((key) => localStorage.getItem(key)), { darkPalette: "ember", lightPalette: "peach" });
  });
  // A palette a later version saved, markup, or nothing: boot.js sets no attribute and tokens.css shows the default.
  const odd = { [PALETTE_KEYS.darkPalette]: "</script>", [PALETTE_KEYS.lightPalette]: "sunset" };
  assert.deepEqual(attributesWith(odd), {});
  assert.deepEqual(bootPalettes((key) => odd[key] ?? null), DEFAULT_PALETTES);
  assert.deepEqual(bootPalettes(() => null), DEFAULT_PALETTES);
});

test("a storage that refuses writes does not stop the palettes being applied", () => {
  const original = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: {
      setItem: () => {
        throw new Error("blocked");
      },
    },
  });
  try {
    assert.doesNotThrow(() => rememberPalettes(DEFAULT_PALETTES));
  } finally {
    if (original) Object.defineProperty(globalThis, "localStorage", original);
    else delete (globalThis as { localStorage?: unknown }).localStorage;
  }
});

test("the first paint follows what rememberTheme stored", () => {
  const stored: Record<string, string> = {};
  const original = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: { setItem: (key: string, value: string) => void (stored[key] = value) },
  });
  try {
    rememberTheme("dark");
    assert.equal(paintWith(stored), "dark");
    rememberTheme("light");
    assert.equal(paintWith(stored), "light");
    // "system" is remembered too, and leaves the choice to the operating system.
    rememberTheme("system");
    assert.equal(paintWith(stored), undefined);
  } finally {
    if (original) Object.defineProperty(globalThis, "localStorage", original);
    else delete (globalThis as { localStorage?: unknown }).localStorage;
  }
});

test("a storage that throws leaves the first paint alone", () => {
  const dataset: Record<string, string> = {};
  runInNewContext(bootScript, {
    localStorage: {
      getItem: () => {
        throw new Error("blocked");
      },
    },
    document: { documentElement: { dataset } },
  });
  assert.equal(dataset.theme, undefined);
});
