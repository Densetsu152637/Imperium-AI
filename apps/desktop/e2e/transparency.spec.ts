// The transparency check (transparency.ts) against a fixture stylesheet that stands in for the
// glass the app does not have yet: it must pass in reduced mode and under forced colours, and
// fail in glass mode (the positive control).

import { readFileSync } from "node:fs";

import { expect, test } from "@playwright/test";

import { GLASS_TOKENS, backdropFilters, expectReducedTransparency, reduceTransparency, restoreTransparency, translucentGlass, type Glass } from "./transparency.ts";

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
