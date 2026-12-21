// The two transparency sliders (Settings → Appearance; src/settings/glass.ts). Window transparency
// asks the shell for native glass and thins the backdrop's ground only once the shell says the
// effect is on; glass transparency thins the panes. They are independent, apply at once, survive
// a reload, and reduced transparency makes both solid.

import type { Page } from "@playwright/test";

import { expect, test } from "./fixtures.ts";
import { openApp } from "./journeys/journey.ts";

const LAYOUT = { environment: "env-demo", session: "s1" };
test.use({ viewport: { width: 1440, height: 900 }, colorScheme: "dark", store: { layout: LAYOUT } });

/** What the root wears and what the stylesheet makes of it. */
const glass = (page: Page) =>
  page.evaluate(() => {
    const root = document.documentElement;
    const alpha = (colour: string) => {
      const parts = colour.match(/[\d.]+/g) ?? [];
      // Two decimals: the browser keeps a painted alpha in eight bits.
      return parts.length > 3 ? Number(Number(parts[3]).toFixed(2)) : 1;
    };
    const paint = (selector: string) => {
      const element = document.querySelector(selector);
      return element ? alpha(getComputedStyle(element).backgroundColor) : null;
    };
    return {
      native: root.dataset.native,
      transparency: root.dataset.transparency,
      glassT: root.style.getPropertyValue("--glass-t"),
      windowT: root.style.getPropertyValue("--window-t"),
      backing: (() => {
        // A custom property keeps its calc() unevaluated; an opacity computes it.
        const probe = document.createElement("i");
        probe.style.opacity = "var(--backing-alpha)";
        root.append(probe);
        const value = Number(Number(getComputedStyle(probe).opacity).toFixed(2));
        probe.remove();
        return value;
      })(),
      // The alpha each surface is really painted with.
      rail: paint(".rail"),
      app: paint(".app"),
      body: alpha(getComputedStyle(document.body).backgroundColor),
    };
  });

async function openAppearance(page: Page) {
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).press("Enter");
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Appearance" }).click();
  await expect(settings.getByRole("heading", { name: "Appearance" })).toBeVisible();
  return settings;
}

test("in a window with a native effect, the window slider lets the desktop through and the glass slider thins the panes, each alone", async ({ page, native }) => {
  // The shell of a Windows 11 or macOS window: it turns the effect on when asked.
  const asked: boolean[] = [];
  native.on("window_glass", (args) => {
    asked.push(Boolean(args.enabled));
    return Boolean(args.enabled);
  });
  await openApp(page);
  // The defaults: a tenth of the ground given up (inside the safe 15 %), most of the glass (a rail keeps 1 - 0.8 × 0.64).
  await expect.poll(async () => (await glass(page)).native).toBe("on");
  expect(await glass(page)).toMatchObject({ glassT: "0.8", windowT: "0.1", backing: 0.9, rail: 0.49, app: 0, body: 0 });
  expect(asked).toEqual([true]);

  const settings = await openAppearance(page);
  await expect(settings.getByRole("img", { name: "Preview of the window with these transparency settings" })).toBeVisible();
  const windowSlider = settings.getByRole("slider", { name: "Window transparency" });
  const glassSlider = settings.getByRole("slider", { name: "Glass transparency" });

  // To the safe limit: the ground keeps 85 % and a rail 36 %, which the contrast test proves readable. No warning yet.
  const warning = settings.getByText("Above 15%, some text may be hard to read over bright or busy desktops.");
  await windowSlider.fill("0.15");
  await glassSlider.fill("1");
  expect(await glass(page)).toMatchObject({ native: "on", backing: 0.85, rail: 0.36 });
  await expect(warning).toHaveCount(0);

  // Past it, to the top: the owner lets the user choose this. The warning shows, no ground is left,
  // and the panes keep the floor (70 %) that holds body text readable, though the glass slider says 36 %.
  await windowSlider.fill("1");
  await expect(warning).toBeVisible();
  expect(await glass(page)).toMatchObject({ native: "on", windowT: "1", backing: 0, rail: 0.7 });
  await windowSlider.fill("0.2");
  await expect(warning).toBeVisible();
  expect(await glass(page)).toMatchObject({ backing: 0.8, rail: 0.36 });

  // The window slider alone: at 0 the effect is off and the window is solid; the panes stay as thin.
  await windowSlider.fill("0");
  await expect.poll(async () => (await glass(page)).native).toBe("off");
  expect(await glass(page)).toMatchObject({ windowT: "0", backing: 1, rail: 0.36, app: 1, body: 1 });
  expect(asked.at(-1)).toBe(false);

  // The glass slider alone: solid panes over a window that lets the desktop through.
  await expect(warning).toHaveCount(0);
  await windowSlider.fill("0.1");
  await glassSlider.fill("0");
  await expect.poll(async () => (await glass(page)).native).toBe("on");
  expect(await glass(page)).toMatchObject({ glassT: "0", backing: 0.9, rail: 1, app: 0 });

  // Saved, and remembered for the first paint of the next start.
  await page.reload();
  await expect(page.getByRole("banner")).toBeVisible();
  await expect.poll(async () => (await glass(page)).native).toBe("on");
  expect(await glass(page)).toMatchObject({ glassT: "0", windowT: "0.1", rail: 1 });
  expect(await page.evaluate(() => [localStorage.getItem("imperium.glass"), localStorage.getItem("imperium.window"), localStorage.getItem("imperium.native")])).toEqual(["0", "0.1", "on"]);
});

test("reduced transparency makes both solid and turns the native effect off, even with the window slider at the top", async ({ page, native }) => {
  const asked: boolean[] = [];
  native.on("window_glass", (args) => {
    asked.push(Boolean(args.enabled));
    return Boolean(args.enabled);
  });
  await openApp(page);
  await expect.poll(async () => (await glass(page)).native).toBe("on");
  // Past the safe limit, at full transparency: reduced still wins.
  const settings = await openAppearance(page);
  await settings.getByRole("slider", { name: "Window transparency" }).fill("1");
  expect(await glass(page)).toMatchObject({ backing: 0 });
  await page.keyboard.press("Escape");
  // The operating system asks for more contrast while the app is open (one of the preferences System follows).
  await page.emulateMedia({ contrast: "more" });
  await expect.poll(async () => (await glass(page)).transparency).toBe("reduced");
  await expect.poll(async () => (await glass(page)).native).toBe("off");
  expect(await glass(page)).toMatchObject({ glassT: "0", windowT: "0", backing: 1, rail: 1, app: 1, body: 1 });
  expect(asked).toEqual([true, false]);
  // And back: the sliders' own values return.
  await page.emulateMedia({ contrast: "no-preference" });
  await expect.poll(async () => (await glass(page)).native).toBe("on");
  expect(await glass(page)).toMatchObject({ glassT: "0.8", windowT: "1", backing: 0 });
});

test("a window with no native effect stays solid behind its panes at any window setting", async ({ page }) => {
  // The harness's own answer to window_glass is false: a browser, Linux, an older Windows.
  await openApp(page);
  const settings = await openAppearance(page);
  await settings.getByRole("slider", { name: "Window transparency" }).fill("1");
  await settings.getByRole("slider", { name: "Glass transparency" }).fill("1");
  await expect.poll(async () => (await glass(page)).rail).toBe(0.36);
  expect(await glass(page)).toMatchObject({ native: "off", windowT: "0", backing: 1, app: 1, body: 1 });
});
