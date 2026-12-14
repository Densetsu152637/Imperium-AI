// How see-through the app is: two fractions the user sets in Settings → Appearance, and what they
// become. `windowTransparency` is how much of the desktop shows through the window where the
// operating system gives it a native effect (Acrylic or Mica on Windows 11, vibrancy on macOS);
// at 0 the effect is off and the window is solid. `glassTransparency` is how thin the panes are
// over the app's own backdrop. Each runs from 0 (solid) to 1 (the most that keeps every text
// readable): the limits below are the clamp, and test/tokenContrast.test.ts proves them, in every
// palette, against a white and a black desktop. Pure: tokens.css computes the same alphas from
// `--window-t` and `--glass-t`, and the tests hold the two together.

export type Sliders = { windowTransparency: number; glassTransparency: number };

export const DEFAULT_SLIDERS: Sliders = { windowTransparency: 0.5, glassTransparency: 0.8 };

type Theme = "dark" | "light";

/**
 * What a slider at 1 takes away, per theme. `window`: the most of the desktop that shows through
 * the backdrop's ground. `tiers`: the most opacity each glass tier (0 to 3) gives up.
 */
export const GLASS_LIMITS: Record<Theme, { window: number; tiers: readonly [number, number, number, number] }> = {
  dark: { window: 0.16, tiers: [0.6, 0.64, 0.5, 0.1] },
  light: { window: 0.15, tiers: [0.55, 0.57, 0.46, 0.1] },
};

/** A saved or remembered value as a fraction from 0 to 1; anything else is the fallback. */
export const fraction = (value: unknown, fallback: number): number =>
  typeof value === "number" && Number.isFinite(value) ? Math.min(1, Math.max(0, value)) : fallback;

/** Both sliders of a settings document, each a fraction or its default: an older document has neither. */
export const slidersOf = (saved: { windowTransparency?: unknown; glassTransparency?: unknown }): Sliders => ({
  windowTransparency: fraction(saved.windowTransparency, DEFAULT_SLIDERS.windowTransparency),
  glassTransparency: fraction(saved.glassTransparency, DEFAULT_SLIDERS.glassTransparency),
});

/**
 * The sliders in effect. Reduced transparency makes both solid, whatever was chosen; a window
 * with no native effect (Linux, an older Windows, a browser, a detached panel) has nothing to
 * show through, so only its panes follow.
 */
export const slidersInEffect = (sliders: Sliders, reduced: boolean, native: boolean): Sliders =>
  reduced ? { windowTransparency: 0, glassTransparency: 0 } : { windowTransparency: native ? sliders.windowTransparency : 0, glassTransparency: sliders.glassTransparency };

/** Whether the window should have its native effect: some of the desktop is to show. */
export const wantsNativeGlass = (sliders: Sliders, reduced: boolean): boolean => !reduced && sliders.windowTransparency > 0;

/** The opacity of the backdrop's ground (`--backing-alpha`) and of each glass tier, as tokens.css computes them. */
export const glassAlphas = (theme: Theme, sliders: Sliders): { backing: number; tiers: [number, number, number, number] } => {
  const limits = GLASS_LIMITS[theme];
  return {
    backing: 1 - sliders.windowTransparency * limits.window,
    tiers: limits.tiers.map((limit) => 1 - sliders.glassTransparency * limit) as [number, number, number, number],
  };
};

/** A fraction as the text boot.js and the stylesheet read. */
export const fractionText = (value: number): string => String(Math.round(fraction(value, 0) * 1000) / 1000);
