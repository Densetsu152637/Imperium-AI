// How see-through the app is: two fractions the user sets in Settings → Appearance, and what they
// become. `windowTransparency` is how much of the desktop shows through the window where the
// operating system gives it a native effect (Acrylic or Mica on Windows 11, vibrancy on macOS);
// at 0 the effect is off and the window is solid, and at 1 none of the backdrop's ground is left.
// `glassTransparency` is how thin the panes are over the app's own backdrop, from 0 (solid) to 1
// (the most that keeps every text readable). Up to `WINDOW_SAFE_LIMIT` every text keeps its
// contrast floor over any desktop, in every palette; past it the owner lets the user choose less
// (docs/22), and only body text is kept readable, by a floor under the panes' opacity.
// test/tokenContrast.test.ts proves both ranges against a white and a black desktop. Pure:
// tokens.css computes the same alphas from `--window-t` and `--glass-t`, and the tests hold the
// two together.

export type Sliders = { windowTransparency: number; glassTransparency: number };

export const DEFAULT_SLIDERS: Sliders = { windowTransparency: 0.1, glassTransparency: 0.8 };

/** The most window transparency at which every text still meets its contrast floor over any desktop. */
export const WINDOW_SAFE_LIMIT = 0.15;

/** Whether a window transparency is past the safe limit: some text may then be hard to read. */
export const pastSafeLimit = (windowTransparency: number): boolean => windowTransparency > WINDOW_SAFE_LIMIT + 1e-9;

type Theme = "dark" | "light";

/**
 * Each theme's limits. `tiers`: the most opacity each glass tier (0 to 3) gives up to the glass
 * slider. `floor`: the opacity tiers 0 to 2 keep once the window slider is well past its safe
 * limit, which is what keeps body text readable there (`glassFloor`).
 */
export const GLASS_LIMITS: Record<Theme, { tiers: readonly [number, number, number, number]; floor: number }> = {
  dark: { tiers: [0.6, 0.64, 0.5, 0.1], floor: 0.7 },
  light: { tiers: [0.55, 0.57, 0.46, 0.1], floor: 0.7 },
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

/** How fast the floor rises past the safe limit: 2 of opacity for each 1 of window transparency. */
export const FLOOR_RISE = 2;

/**
 * The least opacity of tiers 0 to 2 (`--glass-floor`): 0 up to the safe limit, then rising
 * `FLOOR_RISE` for 1 until it reaches the theme's floor, where it stays to the top.
 */
export const glassFloor = (theme: Theme, windowTransparency: number): number =>
  Math.min(GLASS_LIMITS[theme].floor, FLOOR_RISE * Math.max(0, windowTransparency - WINDOW_SAFE_LIMIT));

/**
 * The opacity of the backdrop's ground (`--backing-alpha`) and of each glass tier, as tokens.css
 * computes them from the sliders in effect (`slidersInEffect`: a window with no native effect has
 * `windowTransparency` 0).
 */
export const glassAlphas = (theme: Theme, sliders: Sliders): { backing: number; tiers: [number, number, number, number] } => {
  const floor = glassFloor(theme, sliders.windowTransparency);
  const thinned = GLASS_LIMITS[theme].tiers.map((limit) => 1 - sliders.glassTransparency * limit);
  return {
    backing: 1 - sliders.windowTransparency,
    // A floating surface (tier 3) is near-opaque already; the floor is for the tiers text rests on.
    tiers: thinned.map((alpha, tier) => (tier < 3 ? Math.max(alpha, floor) : alpha)) as [number, number, number, number],
  };
};

/** A fraction as the text boot.js and the stylesheet read. */
export const fractionText = (value: number): string => String(Math.round(fraction(value, 0) * 1000) / 1000);
