// The two transparency sliders (src/settings/glass.ts): what a saved document yields, what is in
// effect, and the alphas they give. test/tokenContrast.test.ts proves those alphas readable and
// holds them to tokens.css. Run with `pnpm test`.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { DEFAULT_SLIDERS, GLASS_LIMITS, fraction, fractionText, glassAlphas, slidersInEffect, slidersOf, wantsNativeGlass } from "../src/settings/glass.ts";

test("a saved document keeps its sliders; one from before them, or with something that is not a fraction, gets the default", () => {
  assert.deepEqual(slidersOf({ windowTransparency: 0.25, glassTransparency: 1 }), { windowTransparency: 0.25, glassTransparency: 1 });
  assert.deepEqual(slidersOf({}), DEFAULT_SLIDERS);
  // Each is kept apart, and 0 (solid) is a choice, not a missing value.
  assert.deepEqual(slidersOf({ windowTransparency: 0 }), { windowTransparency: 0, glassTransparency: DEFAULT_SLIDERS.glassTransparency });
  for (const odd of ["0.5", null, undefined, Number.NaN, Number.POSITIVE_INFINITY, {}, true]) assert.equal(fraction(odd, 0.3), 0.3, String(odd));
  // Out of range is held to the range, never passed on.
  assert.deepEqual([fraction(7, 0), fraction(-1, 1)], [1, 0]);
  // The round trip through the settings document.
  assert.deepEqual(slidersOf(JSON.parse(JSON.stringify({ theme: "dark", ...slidersOf({ windowTransparency: 0.35, glassTransparency: 0.6 }) }))), { windowTransparency: 0.35, glassTransparency: 0.6 });
});

test("the sliders are independent, and reduced transparency makes both solid", () => {
  const sliders = { windowTransparency: 0.6, glassTransparency: 0.9 };
  assert.deepEqual(slidersInEffect(sliders, false, true), sliders);
  // No native effect (Linux, an older Windows, a browser, a detached panel): only the panes follow.
  assert.deepEqual(slidersInEffect(sliders, false, false), { windowTransparency: 0, glassTransparency: 0.9 });
  assert.deepEqual(slidersInEffect(sliders, true, true), { windowTransparency: 0, glassTransparency: 0 });
  // One moves without the other.
  assert.deepEqual(slidersInEffect({ windowTransparency: 1, glassTransparency: 0 }, false, true), { windowTransparency: 1, glassTransparency: 0 });
  assert.deepEqual(slidersInEffect({ windowTransparency: 0, glassTransparency: 1 }, false, true), { windowTransparency: 0, glassTransparency: 1 });
});

test("the window is asked to be native glass only when some desktop is to show", () => {
  assert.equal(wantsNativeGlass({ windowTransparency: 0.05, glassTransparency: 0 }, false), true);
  assert.equal(wantsNativeGlass({ windowTransparency: 0, glassTransparency: 1 }, false), false);
  assert.equal(wantsNativeGlass({ windowTransparency: 1, glassTransparency: 1 }, true), false);
});

test("at 0 everything is opaque, and at 1 each theme gives up exactly its limit and no more", () => {
  for (const theme of ["dark", "light"] as const) {
    assert.deepEqual(glassAlphas(theme, { windowTransparency: 0, glassTransparency: 0 }), { backing: 1, tiers: [1, 1, 1, 1] });
    const thinnest = glassAlphas(theme, { windowTransparency: 1, glassTransparency: 1 });
    assert.equal(thinnest.backing, 1 - GLASS_LIMITS[theme].window);
    assert.deepEqual(thinnest.tiers, GLASS_LIMITS[theme].tiers.map((limit) => 1 - limit));
    // The clamp: most of the ground always stays, and a floating surface stays near-opaque.
    assert.ok(thinnest.backing >= 0.8, `${theme}: the ground keeps a backing tint`);
    assert.ok(thinnest.tiers[3] >= 0.9, `${theme}: tier 3 stays near-opaque`);
    // A raised surface is always the more opaque sheet.
    assert.ok(thinnest.tiers[2] > thinnest.tiers[1], theme);
    // Halfway is halfway: the sliders are linear.
    const half = glassAlphas(theme, { windowTransparency: 0.5, glassTransparency: 0.5 });
    assert.equal(half.backing.toFixed(6), (1 - GLASS_LIMITS[theme].window / 2).toFixed(6));
  }
});

test("a fraction is written as boot.js reads it", () => {
  assert.deepEqual([0, 1, 0.5, 0.35, 1 / 3, 7, -1].map(fractionText), ["0", "1", "0.5", "0.35", "0.333", "1", "0"]);
  const bootScript = readFileSync(new URL("../public/boot.js", import.meta.url), "utf8");
  const pattern = new RegExp(/var fraction = \/(.*)\/;/.exec(bootScript)?.[1] ?? "$^");
  for (const value of [0, 0.05, 0.333, 0.5, 0.95, 1]) assert.ok(pattern.test(fractionText(value)), fractionText(value));
});

test("settings.ts defaults, loads and shows the sliders, and Settings has a slider for each with the preview", () => {
  const source = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");
  const settings = source("../src/settings/settings.ts");
  assert.match(settings, /transparency: "system",\s*\.\.\.DEFAULT_SLIDERS,/);
  assert.ok(settings.includes("...slidersOf(merged),"));
  assert.ok(settings.includes("applyTransparency(settings.transparency, slidersOf(settings));"));
  // Reduced transparency, the app's or the system's, reaches the sliders through the one resolver.
  assert.ok(settings.includes('showGlass(sliders, mode === "reduced");'));
  const fields = source("../src/settings/fields.ts");
  for (const key of ["windowTransparency", "glassTransparency"]) {
    const entry = fields.slice(fields.indexOf(`key: "${key}",`)).split("},")[0];
    assert.ok(entry.includes('section: "appearance",') && entry.includes('type: "slider", min: 0, max: 1,'), key);
  }
  assert.ok(fields.slice(fields.indexOf('key: "glassTransparency",')).split("},")[0].includes("preview: true"));
});
