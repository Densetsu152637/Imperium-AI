// Palettes (Settings → Appearance; src/settings/palettes.ts): each theme has its own picker, a
// choice applies at once, is saved and remembered for the next first paint, leaves the other
// theme's palette alone, and the accent still works on it.

import type { Page } from "@playwright/test";

import { expect, test } from "./fixtures.ts";
import { openApp } from "./journeys/journey.ts";

const LAYOUT = { environment: "env-demo", session: "s1" };
test.use({ viewport: { width: 1440, height: 900 }, store: { layout: LAYOUT } });

/** What the root wears and paints: the palette attributes, `--bg`, the accent, and the loading screen's background. */
const look = (page: Page) =>
  page.evaluate(() => {
    const root = document.documentElement;
    const style = getComputedStyle(root);
    return {
      theme: root.dataset.theme,
      dark: root.dataset.dark,
      light: root.dataset.light,
      bg: style.getPropertyValue("--bg").trim(),
      accent: style.getPropertyValue("--accent").trim(),
      bootBg: style.getPropertyValue("--boot-bg").trim(),
    };
  });

/** Opens Settings on Appearance. */
async function openAppearance(page: Page) {
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).press("Enter");
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Appearance" }).click();
  await expect(settings.getByRole("heading", { name: "Appearance" })).toBeVisible();
  return settings;
}

test("a dark palette applies at once, survives a reload, and is what the first paint wears", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "dark" });
  await openApp(page);
  expect(await look(page)).toMatchObject({ theme: "dark", dark: "navy", light: "lilac", bg: "#040813" });

  const settings = await openAppearance(page);
  const dark = settings.getByRole("radiogroup", { name: "Dark palette" });
  await expect(dark.getByRole("radio")).toHaveCount(4);
  await expect(dark.getByRole("radio", { name: "Navy" })).toBeChecked();
  // Each swatch is a picture of its palette: no two are painted alike.
  const fills = await dark.getByRole("radio").evaluateAll((swatches) => swatches.map((swatch) => getComputedStyle(swatch).backgroundImage));
  expect(new Set(fills).size).toBe(4);
  expect(fills.every((fill) => fill.startsWith("radial-gradient("))).toBe(true);

  await dark.getByRole("radio", { name: "Ember" }).click();
  await expect(dark.getByRole("radio", { name: "Ember" })).toBeChecked();
  // No reload: the root wears it and every token follows.
  expect(await look(page)).toMatchObject({ dark: "ember", light: "lilac", bg: "#0e0806" });
  expect(await page.evaluate(() => localStorage.getItem("imperium.palette.dark"))).toBe("ember");

  await page.reload();
  await expect(page.getByRole("banner")).toBeVisible();
  // The loading screen's own stylesheet (boot.css) has the palette's background too, so the restart shows no other colour first.
  expect(await look(page)).toMatchObject({ dark: "ember", bg: "#0e0806", bootBg: "#0e0806" });
  const again = await openAppearance(page);
  await expect(again.getByRole("radiogroup", { name: "Dark palette" }).getByRole("radio", { name: "Ember" })).toBeChecked();
});

test("a light palette is chosen apart from the dark one, and a coloured accent keeps working on it", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "light" });
  await openApp(page);
  expect(await look(page)).toMatchObject({ theme: "light", light: "lilac", bg: "#f1edfa", accent: "#2a1a66" });

  const settings = await openAppearance(page);
  const light = settings.getByRole("radiogroup", { name: "Light palette" });
  await expect(light.getByRole("radio")).toHaveCount(3);
  await light.getByRole("radio", { name: "Peach" }).click();
  // The white accent inverts to the palette's own ink.
  expect(await look(page)).toMatchObject({ dark: "navy", light: "peach", bg: "#f8ede4", accent: "#4a2410" });

  await settings.getByRole("radiogroup", { name: "Accent colour" }).getByRole("radio", { name: "Cyan" }).click();
  expect(await look(page)).toMatchObject({ light: "peach", bg: "#f8ede4", accent: "#0a7186" });

  // The dark theme still wears navy: the light choice did not touch it.
  await page.emulateMedia({ colorScheme: "dark" });
  await expect.poll(async () => (await look(page)).theme).toBe("dark");
  expect(await look(page)).toMatchObject({ dark: "navy", light: "peach", bg: "#040813" });

  await page.emulateMedia({ colorScheme: "light" });
  await page.reload();
  await expect(page.getByRole("banner")).toBeVisible();
  expect(await look(page)).toMatchObject({ theme: "light", light: "peach", bg: "#f8ede4", bootBg: "#f8ede4" });
});
