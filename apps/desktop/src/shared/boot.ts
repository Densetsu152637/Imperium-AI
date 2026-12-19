// The loading screen in index.html: what shows from the first paint until the panels have
// rendered, and the theme it (and each window's native background) uses before the saved
// settings are read.

import { DARK_PALETTES, DEFAULT_PALETTES, LIGHT_PALETTES, palettesOf, type Palettes } from "../settings/palettes.ts";
import { cell } from "./cell.ts";

/** `--bg` of each theme's default palette (packages/ui styles/tokens.css); every palette's is in settings/palettes.ts, and main.rs repeats them for the native window. */
export const BOOT_BACKGROUND = { dark: DARK_PALETTES[DEFAULT_PALETTES.darkPalette].bg, light: LIGHT_PALETTES[DEFAULT_PALETTES.lightPalette].bg } as const;

/** localStorage key holding the last theme, read by public/boot.js (linked from index.html). */
export const THEME_KEY = "imperium.theme";

/** localStorage keys holding each theme's last palette, read by public/boot.js beside the theme. */
export const PALETTE_KEYS = { darkPalette: "imperium.palette.dark", lightPalette: "imperium.palette.light" } as const;

/** How long the loading screen fades out. */
export const FADE_MS = 180;

/** The loading screen leaves after this even if the panels never report in, so it cannot stick. */
export const FALLBACK_MS = 8000;

/** Remembers the chosen theme ("system" included) for the next launch's first paint. */
export function rememberTheme(theme: string): void {
  try {
    localStorage.setItem(THEME_KEY, theme);
  } catch {
    // Unavailable storage only means the first paint follows the operating system.
  }
}

/**
 * localStorage keys holding the transparency in effect, read by public/boot.js: the two sliders
 * as fractions (0 when reduced transparency made them so), and whether the window was native glass.
 */
export const GLASS_KEYS = { glass: "imperium.glass", window: "imperium.window", native: "imperium.native" } as const;

/** Remembers the transparency in effect for the next launch's first paint. */
export function rememberGlass(inEffect: { glass: string; window: string; native: boolean }): void {
  try {
    localStorage.setItem(GLASS_KEYS.glass, inEffect.glass);
    localStorage.setItem(GLASS_KEYS.window, inEffect.window);
    localStorage.setItem(GLASS_KEYS.native, inEffect.native ? "on" : "off");
  } catch {
    // Unavailable storage only means the first paint uses the default transparency.
  }
}

/** Remembers both palettes for the next launch's first paint. */
export function rememberPalettes(palettes: Palettes): void {
  try {
    localStorage.setItem(PALETTE_KEYS.darkPalette, palettes.darkPalette);
    localStorage.setItem(PALETTE_KEYS.lightPalette, palettes.lightPalette);
  } catch {
    // Unavailable storage only means the first paint uses the default palettes.
  }
}

/** The palettes to paint before the settings load: what `read` remembers under each key, each known or its default. */
export const bootPalettes = (read: (key: string) => string | null): Palettes =>
  palettesOf({ darkPalette: read(PALETTE_KEYS.darkPalette), lightPalette: read(PALETTE_KEYS.lightPalette) });

/** The theme to paint before the settings load: the remembered one, else the system's. */
export function bootTheme(remembered: string | null, systemLight: boolean): "light" | "dark" {
  if (remembered === "light" || remembered === "dark") return remembered;
  return systemLight ? "light" : "dark";
}

/** What the loading screen changes; the real DOM satisfies it, and tests pass fakes. */
export interface SplashParts {
  splash: { dataset: Record<string, string | undefined>; remove(): void } | null;
  /** The element marked `aria-busy` while loading. */
  busy: { removeAttribute(name: string): void } | null;
}

export interface SplashTimers {
  after(ms: number, run: () => void): unknown;
  cancel(handle: unknown): void;
}

/**
 * Arms the loading screen's fallback and returns how to dismiss it: the screen fades out
 * (`data-state="leaving"`), then leaves the page. Dismissing twice, or after the fallback has,
 * does nothing.
 */
export function startSplash(parts: SplashParts, timers: SplashTimers, fallbackMs = FALLBACK_MS): () => void {
  let done = false;
  const fallback = cell<unknown>(undefined);
  const dismiss = (): void => {
    if (done) return;
    done = true;
    timers.cancel(fallback.get());
    parts.busy?.removeAttribute("aria-busy");
    const splash = parts.splash;
    if (!splash) return;
    splash.dataset.state = "leaving";
    timers.after(FADE_MS, () => splash.remove());
  };
  fallback.set(timers.after(fallbackMs, dismiss));
  return dismiss;
}

const dismissSplash = cell<(() => void) | null>(null);

/** Arms the real loading screen; call first thing in the entry module. */
export function armSplash(): void {
  dismissSplash.set(
    startSplash(
      { splash: document.getElementById("boot") as HTMLElement | null, busy: document.body },
      { after: (ms, run) => setTimeout(run, ms), cancel: (handle) => clearTimeout(handle as number) },
    ),
  );
}

/** Runs `dismiss` after two frames, so the panels have painted first. */
export function afterPaint(dismiss: () => void, frame: (run: () => void) => void): void {
  frame(() => frame(dismiss));
}

/** The panels have rendered: fade the loading screen out (after the next paint). */
export function splashDone(): void {
  const dismiss = dismissSplash.get();
  if (!dismiss) return;
  if (typeof requestAnimationFrame === "function") afterPaint(dismiss, (run) => requestAnimationFrame(run));
  else dismiss();
}
