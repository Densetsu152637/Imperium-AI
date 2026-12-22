// The screenshot matrix: a journey's end state in dark, light and reduced transparency, at the
// plan's three window sizes and at any more the journey names (a width its own change is tightest
// at). The pictures are for a person and for browser verification (CI keeps them as the
// `e2e-matrix` artefact); nothing compares them against a baseline, since fonts and anti-aliasing
// differ per runner.

import { mkdirSync } from "node:fs";
import { join } from "node:path";

import type { Page, TestInfo } from "@playwright/test";

import { reduceTransparency, restoreTransparency } from "./transparency.ts";

export const THEMES = ["dark", "light", "reduced"] as const;
export const SIZES = [
  { width: 1440, height: 900 },
  { width: 1024, height: 700 },
  { width: 560, height: 800 },
] as const;

/** A window size the matrix is captured at. */
export type MatrixSize = { width: number; height: number };

/** Where a run's matrix goes: `test-results/matrix/<browser>/<journey>/`. */
export function matrixFolder(testInfo: TestInfo, name: string): string {
  return join(testInfo.project.outputDir, "matrix", testInfo.project.name, name);
}

/** Shows the page in `theme`: `reduced` is the dark theme with transparency reduced. */
async function showTheme(page: Page, theme: (typeof THEMES)[number]): Promise<void> {
  const scheme = theme === "light" ? "light" : "dark";
  await page.emulateMedia({ colorScheme: scheme });
  if (theme === "reduced") await reduceTransparency(page);
  else await restoreTransparency(page);
  // Set on the root as the Appearance setting does, so a journey that chose a theme is shown in each too.
  await page.evaluate((value) => {
    document.documentElement.dataset.theme = value;
  }, scheme);
}

/** Two frames, so a resize or a theme has been laid out and painted. */
const settled = (page: Page): Promise<void> =>
  page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));

/**
 * Saves the page as it is in every theme and size (`<theme>-<width>x<height>.png`): the plan's
 * sizes, then `extraSizes`. Call it last: it leaves the page in the last theme and size.
 */
export async function captureMatrix(page: Page, testInfo: TestInfo, name: string, extraSizes: readonly MatrixSize[] = []): Promise<string[]> {
  const folder = matrixFolder(testInfo, name);
  mkdirSync(folder, { recursive: true });
  const saved: string[] = [];
  for (const size of [...SIZES, ...extraSizes]) {
    await page.setViewportSize(size);
    for (const theme of THEMES) {
      await showTheme(page, theme);
      await settled(page);
      const path = join(folder, `${theme}-${size.width}x${size.height}.png`);
      // In CSS pixels: one image pixel per layout pixel on every browser, which keeps the artefact small.
      await page.screenshot({ path, animations: "disabled", caret: "hide", scale: "css" });
      saved.push(path);
    }
  }
  return saved;
}
