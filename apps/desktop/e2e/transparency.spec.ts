// The transparency check (transparency.ts), twice: against a fixture stylesheet, and against the
// app with its own tokens and glass.css. Each must pass in reduced mode and under forced colours,
// and fail in glass mode (the positive control).

import { readFileSync } from "node:fs";

import { expect, test, type Page } from "@playwright/test";

import { SETTINGS, test as app } from "./fixtures.ts";

import { APP_GLASS, APP_GLASS_TOKENS, GLASS_TOKENS, backdropFilters, expectReducedTransparency, reduceTransparency, restoreTransparency, translucentGlass, type Glass } from "./transparency.ts";

const FIXTURE: Glass = { tokens: GLASS_TOKENS, selectors: [".fixture-pane", ".fixture-card", ".fixture-dialog"] };
const CSS = readFileSync(new URL("./glass-fixture.css", import.meta.url), "utf8");
const PAGE = `<!doctype html><html><head><style>${CSS}</style></head><body>
  <div class="fixture-pane">pane <div class="fixture-card">card</div></div>
  <div class="fixture-dialog">dialog</div>
</body></html>`;

test("glass mode: the tokens and the elements painted with them are translucent, and the dialog blurs", async ({ page }) => {
  await page.setContent(PAGE);
  await restoreTransparency(page);
  const translucent = await translucentGlass(page, FIXTURE);
  // Every token and every selector is reported: a check that found nothing here would prove nothing.
  for (const name of [...FIXTURE.tokens, ...FIXTURE.selectors]) expect(translucent.some((entry) => entry.startsWith(`${name}:`)), name).toBe(true);
  const blurred = await backdropFilters(page);
  expect(blurred).toHaveLength(2);
  expect(blurred.map((entry) => entry.split(":")[0])).toEqual(["div.fixture-dialog", "div.fixture-dialog"]);
  expect(blurred[1]).toContain("::before");
  await expect(expectReducedTransparency(page, FIXTURE)).rejects.toThrow(/backdrop-filter/);
});

test("reduced mode: nothing blurs and the glass is opaque", async ({ page }) => {
  await page.setContent(PAGE);
  await reduceTransparency(page);
  expect(await backdropFilters(page)).toEqual([]);
  expect(await translucentGlass(page, FIXTURE)).toEqual([]);
  await expectReducedTransparency(page, FIXTURE);
});

test("a glass token that is not defined is reported", async ({ page }) => {
  await page.setContent(PAGE);
  await reduceTransparency(page);
  expect(await translucentGlass(page, { tokens: ["--glass-9"], selectors: [] })).toEqual(["--glass-9: not defined"]);
});

test("forced colours are always reduced, whatever the setting says", async ({ page }) => {
  await page.setContent(PAGE);
  await restoreTransparency(page);
  await page.emulateMedia({ forcedColors: "active" });
  await expectReducedTransparency(page, FIXTURE);
});

// ---- The app itself: its tokens (packages/ui styles/tokens.css) and the selectors of glass.css ----

/** The command palette: a dialog, so a tier 3 surface, the one blurred tier. */
async function openPalette(page: Page): Promise<void> {
  await page.goto("/");
  await expect(page.getByRole("button", { name: /Fix the parser/ }).first()).toBeVisible();
  await page.keyboard.press("ControlOrMeta+k");
  await expect(page.getByRole("dialog", { name: "Command palette" })).toBeVisible();
}

app.describe("the app, with Transparency set to Glass", () => {
  app.use({ store: { settings: { ...SETTINGS, transparency: "glass" } } });

  app("glass mode: every glass token and the panes are translucent, and the open dialog blurs", async ({ page }) => {
    await openPalette(page);
    expect(await page.evaluate(() => document.documentElement.dataset.transparency)).toBe("glass");
    expect(APP_GLASS, "the app has glass").not.toBeNull();
    const translucent = await translucentGlass(page, APP_GLASS!);
    // The positive control: every token, and one selector of each tier that is on screen.
    for (const name of [...APP_GLASS_TOKENS, '.panel[data-panel="session"]', ".titlebar", ".composer", ".settings-window"]) {
      expect(translucent.some((entry) => entry.startsWith(`${name}:`)), name).toBe(true);
    }
    const blurred = await backdropFilters(page);
    expect(blurred.some((entry) => entry.includes("settings-window"))).toBe(true);
    await expect(expectReducedTransparency(page)).rejects.toThrow(/backdrop-filter/);
  });

  app("forced colours are always reduced, though the setting says Glass", async ({ page, browserName }) => {
    app.skip(browserName !== "chromium", "only Chromium emulates forced colours");
    await page.emulateMedia({ forcedColors: "active" });
    await openPalette(page);
    expect(await page.evaluate(() => document.documentElement.dataset.transparency)).toBe("reduced");
    await expectReducedTransparency(page);
  });
});

app.describe("the app, with Transparency set to Reduced", () => {
  app.use({ store: { settings: { ...SETTINGS, transparency: "reduced" } } });

  app("reduced mode: nothing blurs and every glass token and pane is opaque", async ({ page }) => {
    await openPalette(page);
    expect(await page.evaluate(() => document.documentElement.dataset.transparency)).toBe("reduced");
    await expectReducedTransparency(page);
  });
});

app("the app follows the system: more contrast means reduced, and back", async ({ page }) => {
  await page.emulateMedia({ contrast: "more" });
  await openPalette(page);
  await expect.poll(() => page.evaluate(() => document.documentElement.dataset.transparency)).toBe("reduced");
  await expectReducedTransparency(page);
  await page.emulateMedia({ contrast: "no-preference" });
  await expect.poll(() => page.evaluate(() => document.documentElement.dataset.transparency)).toBe("glass");
});
