// The backdrop as one picture (src/app/backdrop): the window paints a picture of its gradient
// stack, the picture looks as the stylesheet's gradients do in every palette of both themes at
// one and two device pixels per CSS pixel, it follows the palette and the window's size, and a
// flat backdrop has no picture.

import type { Page } from "@playwright/test";

import { DARK_PALETTES, LIGHT_PALETTES } from "../src/settings/palettes.ts";
import { expect, test } from "./fixtures.ts";
import { openApp } from "./journeys/journey.ts";

const LAYOUT = { environment: "env-demo", session: "s1" };
test.use({ viewport: { width: 1440, height: 900 }, colorScheme: "dark", store: { layout: LAYOUT } });

/**
 * How far the picture may be from the gradients. Both are drawn by the same engine, layer over
 * layer in eight bits, so what is left is rounding: no channel of any pixel differs by more than
 * `MAX_STEP` of 255, and at most `MAX_SHARE` of the pixels differ by more than one. Measured on
 * Windows at both pixel ratios (docs/07-desktop-ui.md, Theming): Chromium 4 and 0.7 %, WebKit 3
 * and 1.2 %; two in three pixels are identical.
 */
const MAX_STEP = 6;
const MAX_SHARE = 0.02;

const LOOKS = [
  ...Object.keys(DARK_PALETTES).map((palette) => ({ theme: "dark", palette })),
  ...Object.keys(LIGHT_PALETTES).map((palette) => ({ theme: "light", palette })),
] as const;

/** Only the backdrop: everything the window draws over it is hidden. */
const BARE = ".app > * { visibility: hidden !important; }";
/** The stylesheet's gradients again, over the inline picture. */
const GRADIENTS = ".app { background-image: var(--backdrop) !important; }";

const app = (page: Page) => page.locator(".app");

/** Waits for the picture of the look the root wears now. */
const pictured = (page: Page) => expect(app(page)).toHaveAttribute("data-backdrop", "image");

/** Two drawn frames: the window has noticed a change of the root by then, and dropped a picture of the old look. */
const noticed = (page: Page) => page.evaluate(() => new Promise<void>((drawn) => requestAnimationFrame(() => requestAnimationFrame(() => drawn()))));

/** Sets the theme and its palette as Settings does: attributes of the root. */
async function wear(page: Page, theme: string, palette: string): Promise<void> {
  await page.evaluate(
    ([theme, palette]) => {
      const root = document.documentElement;
      root.dataset.theme = theme;
      root.dataset[theme === "light" ? "light" : "dark"] = palette;
    },
    [theme, palette] as const,
  );
  await noticed(page);
}

/** The window with the picture, then with the gradients: two screenshots of the same pixels. */
async function bothWays(page: Page): Promise<{ picture: Buffer; gradients: Buffer }> {
  const picture = await page.screenshot();
  const style = await page.addStyleTag({ content: GRADIENTS });
  const gradients = await page.screenshot();
  await style.evaluate((element) => (element as Element).remove());
  return { picture, gradients };
}

/** The largest difference of any channel of any pixel, and the share of pixels that differ by more than one; decoded by the page. */
const difference = (page: Page, a: Buffer, b: Buffer) =>
  page.evaluate(
    async ([first, second]) => {
      const pixels = async (base64: string) => {
        const bitmap = await createImageBitmap(await (await fetch(`data:image/png;base64,${base64}`)).blob());
        const canvas = Object.assign(document.createElement("canvas"), { width: bitmap.width, height: bitmap.height });
        const ctx = canvas.getContext("2d")!;
        ctx.drawImage(bitmap, 0, 0);
        return ctx.getImageData(0, 0, bitmap.width, bitmap.height);
      };
      const [one, two] = [await pixels(first), await pixels(second)];
      let max = 0;
      let beyondOne = 0;
      for (let index = 0; index < one.data.length; index += 4) {
        const worst = Math.max(...[0, 1, 2, 3].map((channel) => Math.abs(one.data[index + channel]! - two.data[index + channel]!)));
        if (worst > 1) beyondOne++;
        max = Math.max(max, worst);
      }
      return { width: one.width, height: one.height, same: one.width === two.width && one.height === two.height, max, share: beyondOne / (one.width * one.height) };
    },
    [a.toString("base64"), b.toString("base64")] as const,
  );

for (const deviceScaleFactor of [1, 2]) {
  test.describe(`at ${deviceScaleFactor} device pixels per pixel`, () => {
    test.use({ deviceScaleFactor });

    test("the picture of the backdrop matches the gradients in every palette of both themes", async ({ page }, testInfo) => {
      await openApp(page);
      await page.addStyleTag({ content: BARE });
      const measured: string[] = [];
      for (const { theme, palette } of LOOKS) {
        await wear(page, theme, palette);
        await pictured(page);
        const { picture, gradients } = await bothWays(page);
        const { width, height, same, max, share } = await difference(page, picture, gradients);
        measured.push(`${theme} ${palette}: at most ${max} of 255, ${(share * 100).toFixed(2)} % of pixels beyond 1`);
        expect(same && width === 1440 * deviceScaleFactor && height === 900 * deviceScaleFactor, `${theme} ${palette}: the two screenshots are the window`).toBe(true);
        expect(max, `${theme} ${palette}: the picture against the gradients`).toBeLessThanOrEqual(MAX_STEP);
        expect(share, `${theme} ${palette}: pixels more than one step from the gradients`).toBeLessThanOrEqual(MAX_SHARE);
      }
      testInfo.annotations.push({ type: "backdrop parity", description: measured.join("; ") });
    });

    test("the picture matches the gradients over native glass, where the ground is thinned", async ({ page }, testInfo) => {
      await openApp(page);
      await page.addStyleTag({ content: BARE });
      await pictured(page);
      // What Settings writes once the shell says the window is native glass (settings.ts, paintGlass).
      await page.evaluate(() => {
        document.documentElement.dataset.native = "on";
        document.documentElement.style.setProperty("--window-t", "0.5");
      });
      await noticed(page);
      await pictured(page);
      const { picture, gradients } = await bothWays(page);
      const { max, share } = await difference(page, picture, gradients);
      testInfo.annotations.push({ type: "backdrop parity", description: `native glass: at most ${max} of 255, ${(share * 100).toFixed(2)} % of pixels beyond 1` });
      // A see-through picture is kept with its alpha multiplied in, then divided out again in the
      // PNG, which costs a step more of rounding: at most 4 (Chromium) and 5 (WebKit) measured,
      // with 5 % and 31 % of pixels beyond 1. So only the largest step is held here.
      expect(max).toBeLessThanOrEqual(MAX_STEP);
    });
  });
}

test("the picture is one image with a pixel for each of the window's, and a resize draws it again", async ({ page }) => {
  await openApp(page);
  await pictured(page);
  const size = () =>
    app(page).evaluate(async (element) => {
      const image = new Image();
      image.src = /^url\("(.*)"\)$/.exec(element.style.backgroundImage)?.[1] ?? "";
      await image.decode();
      return { width: image.naturalWidth / devicePixelRatio, height: image.naturalHeight / devicePixelRatio, layers: getComputedStyle(element).backgroundImage.split("gradient(").length - 1 };
    });
  expect(await size()).toEqual({ width: 1440, height: 900, layers: 0 });
  await page.setViewportSize({ width: 1024, height: 700 });
  await expect.poll(size).toEqual({ width: 1024, height: 700, layers: 0 });
});

test("a flat backdrop has no picture, and glass draws one again", async ({ page }) => {
  await openApp(page);
  await pictured(page);
  await page.evaluate(() => (document.documentElement.dataset.transparency = "reduced"));
  await expect(app(page)).not.toHaveAttribute("data-backdrop");
  expect(await app(page).evaluate((element) => [element.style.backgroundImage, getComputedStyle(element).backgroundImage])).toEqual(["", "none"]);
  await page.evaluate(() => (document.documentElement.dataset.transparency = "glass"));
  await noticed(page);
  await pictured(page);
});
