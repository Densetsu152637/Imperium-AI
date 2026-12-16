// The backdrop as one picture (src/app/backdrop): the window paints a picture of its gradient
// stack, the picture looks as the stylesheet's gradients do in every palette of both themes at
// one, one and a half and two device pixels per CSS pixel, it follows the palette and the
// window's size, and a flat backdrop has no picture.

import type { Page } from "@playwright/test";

import { imageSize } from "../src/app/backdrop/prerender.ts";
import { DARK_PALETTES, LIGHT_PALETTES } from "../src/settings/palettes.ts";
import { expect, test } from "./fixtures.ts";
import { openApp } from "./journeys/journey.ts";

const LAYOUT = { environment: "env-demo", session: "s1" };
test.use({ viewport: { width: 1440, height: 900 }, colorScheme: "dark", store: { layout: LAYOUT } });

/**
 * How far the picture may be from the gradients, in steps of 255 of one colour channel: the
 * largest step of any pixel, and the mean step over all of them. Both are drawn by the same
 * engine, layer over layer in eight bits, which leaves rounding, and the picture is small and
 * stretched over the window, which the smooth backdrop hides. Over
 * native glass the picture is see-through: it is kept with its alpha multiplied in and divided
 * out again in the PNG, which costs a step more. The measurements are in docs/07-desktop-ui.md
 * (Theming).
 */
const LIMITS = { opaque: { step: 8, mean: 1.25 }, native: { step: 8, mean: 1.75 } };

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

/** The largest difference of any channel of any pixel, and the mean of every pixel's largest; decoded by the page. */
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
      let sum = 0;
      for (let index = 0; index < one.data.length; index += 4) {
        const worst = Math.max(...[0, 1, 2, 3].map((channel) => Math.abs(one.data[index + channel]! - two.data[index + channel]!)));
        sum += worst;
        max = Math.max(max, worst);
      }
      return { width: one.width, height: one.height, same: one.width === two.width && one.height === two.height, max, mean: sum / (one.width * one.height) };
    },
    [a.toString("base64"), b.toString("base64")] as const,
  );

for (const deviceScaleFactor of [1, 1.5, 2]) {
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
        const { width, height, same, max, mean } = await difference(page, picture, gradients);
        measured.push(`${theme} ${palette}: at most ${max} of 255, mean ${mean.toFixed(3)}`);
        if (process.env.BACKDROP_PRINT) console.log("PARITY", testInfo.project.name, deviceScaleFactor, measured.at(-1));
        expect(same && width === 1440 * deviceScaleFactor && height === 900 * deviceScaleFactor, `${theme} ${palette}: the two screenshots are the window`).toBe(true);
        expect(max, `${theme} ${palette}: the largest step from the gradients`).toBeLessThanOrEqual(LIMITS.opaque.step);
        expect(mean, `${theme} ${palette}: the mean step from the gradients`).toBeLessThanOrEqual(LIMITS.opaque.mean);
      }
      testInfo.annotations.push({ type: "backdrop parity", description: measured.join("; ") });
    });

    for (const through of ["0.5", "1"]) {
      test(`the picture matches the gradients over native glass with the ground thinned by ${through}`, async ({ page }, testInfo) => {
        await openApp(page);
        await page.addStyleTag({ content: BARE });
        await pictured(page);
        // What Settings writes once the shell says the window is native glass (settings.ts, paintGlass).
        await page.evaluate((through) => {
          document.documentElement.dataset.native = "on";
          document.documentElement.style.setProperty("--window-t", through);
        }, through);
        await noticed(page);
        await pictured(page);
        const { picture, gradients } = await bothWays(page);
        const { max, mean } = await difference(page, picture, gradients);
        const measured = `native glass ${through}: at most ${max} of 255, mean ${mean.toFixed(3)}`;
        testInfo.annotations.push({ type: "backdrop parity", description: measured });
        if (process.env.BACKDROP_PRINT) console.log("PARITY", testInfo.project.name, deviceScaleFactor, measured);
        expect(max).toBeLessThanOrEqual(LIMITS.native.step);
        expect(mean).toBeLessThanOrEqual(LIMITS.native.mean);
      });
    }
  });
}

test("the picture is one small image of the window's shape, and a resize draws it again", async ({ page }) => {
  await openApp(page);
  await pictured(page);
  // While a new picture settles in it is painted over the old one: two images, so not yet the one.
  const size = () =>
    app(page).evaluate(async (element) => {
      const urls = [...element.style.backgroundImage.matchAll(/url\("([^"]*)"\)/g)].map((match) => match[1] ?? "");
      const image = new Image();
      image.src = urls[0] ?? "";
      await image.decode().catch(() => undefined);
      return { images: urls.length, width: image.naturalWidth, height: image.naturalHeight, layers: getComputedStyle(element).backgroundImage.split("gradient(").length - 1 };
    });
  expect(await size()).toEqual({ images: 1, ...imageSize(1440, 900, 1), layers: 0 });
  await page.setViewportSize({ width: 1024, height: 700 });
  expect(imageSize(1024, 700, 1)).not.toEqual(imageSize(1440, 900, 1));
  await expect.poll(size).toEqual({ images: 1, ...imageSize(1024, 700, 1), layers: 0 });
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

test("forced colours drop the picture: the system's colours are not painted over", async ({ page, browserName }) => {
  test.skip(browserName !== "chromium", "only Chromium emulates forced colours");
  await openApp(page);
  await pictured(page);
  await page.emulateMedia({ forcedColors: "active" });
  await expect(app(page)).not.toHaveAttribute("data-backdrop");
  expect(await app(page).evaluate((element) => [element.style.backgroundImage, getComputedStyle(element).backgroundImage])).toEqual(["", "none"]);
  await page.emulateMedia({ forcedColors: "none" });
  await noticed(page);
  await pictured(page);
});
