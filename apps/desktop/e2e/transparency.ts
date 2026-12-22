// Goal 3 of the UI plan, "reduced transparency is complete": with transparency reduced, no
// element computes a `backdrop-filter`, the `--glass-*` tokens resolve to opaque colours, and no
// element `glass.css` paints with them is translucent.
//
// The app's glass is the tokens of packages/ui styles/tokens.css and the selectors of its
// glass.css, read from that file so the two cannot drift (`APP_GLASS`). Both halves are also
// proven against a fixture stylesheet (`glass-fixture.css`, in `transparency.spec.ts`).

import { readFileSync } from "node:fs";

import { expect, type Page } from "@playwright/test";

/** The glass tints of the plan's token table, which the fixture defines in full. */
export const GLASS_TOKENS = ["--glass-0", "--glass-1", "--glass-2", "--glass-2-float", "--glass-3"];

/** The glass tints the app defines: its composer is docked, so tier 2 has no floating form. */
export const APP_GLASS_TOKENS = ["--glass-0", "--glass-1", "--glass-2", "--glass-3"];

/** What to check on a page that has glass: its tokens and the selectors its stylesheet paints with them. */
export type Glass = { tokens: string[]; selectors: string[] };

/** The selectors of every rule in a stylesheet that paints with a `--glass-N` tint. */
export function glassSelectors(css: string): string[] {
  const text = css.replace(/\/\*[\s\S]*?\*\//g, "");
  return [...text.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
    .filter((rule) => /var\(--glass-\d[\w-]*\)/.test(rule[2]))
    .flatMap((rule) => rule[1].split(",").map((selector) => selector.trim()));
}

/** The app's glass: its tokens and every selector `glass.css` paints with them. The journeys check it in reduced mode. */
export const APP_GLASS: Glass | null = {
  tokens: APP_GLASS_TOKENS,
  selectors: glassSelectors(readFileSync(new URL("../../../packages/ui/src/styles/glass.css", import.meta.url), "utf8")),
};

/**
 * Puts the page in reduced-transparency mode as the plan defines it: the root's
 * `data-transparency="reduced"` (what the setting sets) and `prefers-contrast: more` (one of the
 * system signals the `system` setting follows).
 */
export async function reduceTransparency(page: Page): Promise<void> {
  await page.emulateMedia({ contrast: "more" });
  await page.evaluate(() => {
    document.documentElement.dataset.transparency = "reduced";
  });
}

/** Back to glass: the attribute says so and the system asks for nothing. */
export async function restoreTransparency(page: Page): Promise<void> {
  await page.emulateMedia({ contrast: "no-preference" });
  await page.evaluate(() => {
    document.documentElement.dataset.transparency = "glass";
  });
}

/** Every element, `::before` and `::after` whose computed `backdrop-filter` is not `none`, described. */
export async function backdropFilters(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const found: string[] = [];
    const describe = (element: Element, pseudo: string): string => {
      const id = element.id ? `#${element.id}` : "";
      const classes = typeof element.className === "string" && element.className ? `.${element.className.trim().split(/\s+/).join(".")}` : "";
      return `${element.tagName.toLowerCase()}${id}${classes}${pseudo}`;
    };
    for (const element of document.querySelectorAll("*")) {
      for (const pseudo of ["", "::before", "::after"]) {
        const style = getComputedStyle(element, pseudo || null);
        // No box, no pseudo-element.
        if (pseudo && style.content === "none") continue;
        const filter = style.backdropFilter || style.getPropertyValue("-webkit-backdrop-filter");
        if (filter && filter !== "none") found.push(`${describe(element, pseudo)}: ${filter}`);
      }
    }
    return found;
  });
}

/**
 * What of the page's glass is translucent: a token that resolves to a colour with alpha below 1
 * (or to nothing), and an element matching one of the selectors whose background colour is. In
 * reduced mode this is empty; in glass mode it is not, which is the check's positive control.
 */
export async function translucentGlass(page: Page, glass: Glass): Promise<string[]> {
  return page.evaluate(({ tokens, selectors }) => {
    /** The alpha of a computed colour: `rgb(…)`, `rgba(…, a)` or `color(… / a)`. */
    const alpha = (colour: string): number => {
      const legacy = /^rgba\(.*,\s*([\d.]+%?)\)$/.exec(colour);
      const modern = /\/\s*([\d.]+%?)\s*\)$/.exec(colour);
      const text = legacy?.[1] ?? modern?.[1];
      if (text === undefined) return colour === "transparent" ? 0 : 1;
      return text.endsWith("%") ? Number.parseFloat(text) / 100 : Number.parseFloat(text);
    };
    const found: string[] = [];
    // A token resolves through whatever it refers to (`var(--surface)`, `color-mix(…)`) on a probe.
    const probe = document.createElement("div");
    document.body.append(probe);
    for (const token of tokens) {
      if (!getComputedStyle(document.documentElement).getPropertyValue(token).trim()) {
        found.push(`${token}: not defined`);
        continue;
      }
      probe.style.backgroundColor = `var(${token})`;
      const colour = getComputedStyle(probe).backgroundColor;
      if (alpha(colour) < 1) found.push(`${token}: ${colour}`);
    }
    probe.remove();
    for (const selector of selectors) {
      for (const element of document.querySelectorAll(selector)) {
        const colour = getComputedStyle(element).backgroundColor;
        if (alpha(colour) < 1) found.push(`${selector}: ${colour}`);
      }
    }
    return found;
  }, glass);
}

/**
 * Goal 3's check on the page as it is: call it in reduced mode (`reduceTransparency`). The
 * `backdrop-filter` half always runs; the token half runs once the app has glass (`APP_GLASS`).
 */
export async function expectReducedTransparency(page: Page, glass: Glass | null = APP_GLASS): Promise<void> {
  expect(await backdropFilters(page), "elements with a backdrop-filter in reduced mode").toEqual([]);
  // Polled: a control's background takes its transition's time to become opaque.
  if (glass) await expect.poll(() => translucentGlass(page, glass), { message: "translucent glass in reduced mode" }).toEqual([]);
}
