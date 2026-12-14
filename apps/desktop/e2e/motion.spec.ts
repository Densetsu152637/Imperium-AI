// A change of view is a view transition (packages/ui/src/motion.ts; docs/22, Motion): the dialog's
// pages and its closing go through document.startViewTransition, and with reduced motion (the
// operating system's preference or the app's setting) none is started and the view still changes.

import type { Page } from "@playwright/test";

import { expect, test } from "./fixtures.ts";
import { openApp } from "./journeys/journey.ts";

const LAYOUT = { environment: "env-demo", session: "s1" };
test.use({ viewport: { width: 1440, height: 900 }, colorScheme: "dark", store: { layout: LAYOUT } });

type Counted = { __transitions?: number };

/** Counts the view transitions the page starts, where the browser has the API. */
async function countTransitions(page: Page): Promise<void> {
  await page.addInitScript(() => {
    const start = document.startViewTransition;
    if (typeof start !== "function") return;
    (window as Counted).__transitions = 0;
    document.startViewTransition = function (...args: Parameters<typeof start>) {
      (window as Counted).__transitions = ((window as Counted).__transitions ?? 0) + 1;
      return start.apply(document, args);
    } as typeof start;
  });
}

/** The transitions started so far, or null where the browser has no View Transitions API. */
const started = (page: Page): Promise<number | null> => page.evaluate(() => (window as Counted).__transitions ?? null);

/** Opens Settings, goes to a page of it and closes it with Esc; the dialog's own checks hold in every browser. */
async function throughSettings(page: Page): Promise<void> {
  await openApp(page);
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).press("Enter");
  const settings = page.getByRole("dialog", { name: "Settings" });
  await expect(settings).toBeVisible();
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Appearance" }).click();
  await expect(settings.getByRole("heading", { name: "Appearance" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(settings).toHaveCount(0);
  // Focus is back on the button that opened the dialog, transition or not.
  await expect(page.getByRole("banner").getByRole("button", { name: "Settings" })).toBeFocused();
}

test("a dialog's page and its closing are view transitions, and the page takes clicks while one runs", async ({ page }) => {
  await countTransitions(page);
  await throughSettings(page);
  const count = await started(page);
  // A browser without the API changes the view at once: the journey above still passed.
  test.skip(count === null, "this browser has no View Transitions API");
  expect(count).toBe(2);
  // The pictures of a transition never take the pointer (base.css): a click made as one starts lands on the page.
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).press("Enter");
  await page.keyboard.press("Escape");
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).click();
  await expect(page.getByRole("dialog", { name: "Settings" })).toBeVisible();
});

test("with reduced motion no view transition starts and the view still changes", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await countTransitions(page);
  await throughSettings(page);
  const count = await started(page);
  test.skip(count === null, "this browser has no View Transitions API");
  expect(count).toBe(0);
});
