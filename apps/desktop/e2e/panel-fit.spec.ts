// Whole things or none (docs/22: nothing is clipped): in every panel of the side rails, at every
// window size, no line of text and no control is cut by an edge. An empty state, and what shares a
// panel with one (an address bar, a card), is shown whole or not at all, its box as well as its words. Content that is longer
// than its panel (a list, a table, a diff) scrolls: there a line may meet the scrolling body's own
// top or bottom edge, and nothing else may cut anything.
//
// The check reads client rectangles, not class names, so a panel added later is held to it too.

import type { Page } from "@playwright/test";

import { MODEL_TABLE, fakeLocalModels, fakeReview, localModel } from "./fake-data.ts";
import { expect, test } from "./fixtures.ts";
import { openApp } from "./journeys/journey.ts";

const WIDTHS = [1440, 1200, 860];
const HEIGHTS = [900, 700];
const GIB = 1024 ** 3;

test.use({ store: { layout: { environment: "env-demo", session: "s1" } } });

/** What is cut in the rails' panels: `panel: what (by which edge)`, one entry per cut thing. */
function cuts(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const found: string[] = [];
    const near = 1;
    type Box = { left: number; top: number; right: number; bottom: number };
    const outside = (box: Box, clip: Box) => box.right <= clip.left + near || box.left >= clip.right - near || box.bottom <= clip.top + near || box.top >= clip.bottom - near;
    const cutAcross = (box: Box, clip: Box) => box.top < clip.top - near || box.bottom > clip.bottom + near;
    const cutAlong = (box: Box, clip: Box) => box.left < clip.left - near || box.right > clip.right + near;
    const clientBox = (element: Element): Box => {
      const box = element.getBoundingClientRect();
      const left = box.left + element.clientLeft;
      const top = box.top + element.clientTop;
      return { left, top, right: left + element.clientWidth, bottom: top + element.clientHeight };
    };
    for (const body of document.querySelectorAll<HTMLElement>(".rail .panel:not(.collapsed) > .panel-body")) {
      if (body.clientHeight === 0) continue;
      const panel = body.closest<HTMLElement>(".panel")!.dataset.panel ?? "?";
      const scrolls = body.scrollHeight > body.clientHeight + near;
      // A body that leads with an empty state (its child, or inside its child) has nothing to scroll
      // to: nothing in it may be cut, whatever else it holds. So may nothing in a body that does not scroll.
      const strict = !scrolls || !!body.querySelector(":scope > .empty-state, :scope > * > .empty-state");
      /** How `box`, drawn by `owner`, meets the boxes that clip it: null when whole or not drawn at all. */
      const verdict = (box: Box, owner: Element, isControl: boolean): string | null => {
        if (box.right - box.left < 2 || box.bottom - box.top < 2) return null;
        for (let clip: Element | null = owner.parentElement; clip; clip = clip === body ? null : clip.parentElement) {
          const style = getComputedStyle(clip);
          if (style.overflowX === "visible" && style.overflowY === "visible") continue;
          const edge = clientBox(clip);
          if (outside(box, edge)) return null;
          // A line that ends in an ellipsis is cut along its length on purpose.
          const along = cutAlong(box, edge) && (isControl || style.textOverflow !== "ellipsis") && style.overflowX !== "visible";
          const across = cutAcross(box, edge) && style.overflowY !== "visible";
          if (along) return `along, by ${clip.className || clip.tagName}`;
          if (across && (strict || clip !== body)) return `across, by ${clip.className || clip.tagName}`;
        }
        return null;
      };
      const shown = (element: Element) => {
        const style = getComputedStyle(element);
        return style.visibility !== "hidden" && style.display !== "none" && !element.closest(".visually-hidden, [hidden]");
      };
      // Controls, and boxes with an edge of their own (a card, a field, a notice): a sliver of one is a cut thing too.
      const edged = (element: Element) => {
        const style = getComputedStyle(element);
        return style.borderTopStyle !== "none" && Number.parseFloat(style.borderTopWidth) > 0 && style.borderTopColor !== "rgba(0, 0, 0, 0)";
      };
      for (const control of body.querySelectorAll("*")) {
        if (!control.matches("button, input, textarea, select, a[href], [role='switch']") && !edged(control)) continue;
        if (!shown(control)) continue;
        const how = verdict(control.getBoundingClientRect(), control, true);
        if (how) found.push(`${panel}: ${control.getAttribute("aria-label") ?? (control.textContent?.trim().slice(0, 30) || control.tagName)} (${how})`);
      }
      const walker = document.createTreeWalker(body, NodeFilter.SHOW_TEXT);
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        const owner = node.parentElement;
        if (!owner || !node.textContent?.trim() || !shown(owner)) continue;
        const range = document.createRange();
        range.selectNodeContents(node);
        for (const line of range.getClientRects()) {
          const how = verdict(line, owner, false);
          if (how) {
            found.push(`${panel}: "${node.textContent.trim().slice(0, 30)}" (${how})`);
            break;
          }
        }
      }
    }
    return found;
  });
}

/** Every window size in turn: the layout settles, then nothing is cut. */
async function expectWholeAtEverySize(page: Page): Promise<void> {
  for (const width of WIDTHS) {
    for (const height of HEIGHTS) {
      await page.setViewportSize({ width, height });
      await expect.poll(() => cuts(page), `${width}x${height}`).toEqual([]);
    }
  }
}

test("empty panels show whole lines and whole controls, or leave them out, at every window size", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await openApp(page);
  await expect(page.locator('.rail .panel[data-panel="agents"] .empty-state-title')).toBeVisible();
  await expectWholeAtEverySize(page);
});

test("what comes first shows first: at 1440x900 every empty panel shows its title, and a one-line hint with it", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await openApp(page);
  for (const [name, title] of [["agents", "No subagents"], ["review", "No review"], ["models", "No model table yet"], ["telemetry", "No models in use"], ["worktrees", "No worktrees"]] as const) {
    await expect(page.locator(`.rail .panel[data-panel="${name}"]`).getByText(title, { exact: true })).toBeInViewport({ ratio: 1 });
  }
  // Nearly 1: an engine may draw a line's box a fraction of a pixel taller than the line's height.
  await expect(page.locator('.rail .panel[data-panel="agents"]').getByText("Subagents appear here when the agent delegates work.")).toBeInViewport({ ratio: 0.95 });
  // Preview's address comes before its empty state.
  await expect(page.locator('.rail .panel[data-panel="preview"]').getByRole("textbox", { name: "Preview address" })).toBeInViewport({ ratio: 1 });
});

test("a control left out for want of room is shown again when the keyboard reaches it", async ({ page }) => {
  // At 700 px high a stacked panel's body is lower than one control, so Preview's bar is left out.
  await page.setViewportSize({ width: 860, height: 700 });
  await openApp(page);
  const address = page.locator('.rail .panel[data-panel="preview"]').getByRole("textbox", { name: "Preview address" });
  await expect(address).not.toBeInViewport();
  await address.focus();
  // Nearly whole: the body, lower than the field with its ring, scrolls to it.
  await expect(address).toBeInViewport({ ratio: 0.9 });
});

test("Preview's address bar is one row and Usage's empty line a title and a hint, whole at 860 px", async ({ page }) => {
  await page.setViewportSize({ width: 860, height: 900 });
  await openApp(page);
  const preview = page.locator('.rail .panel[data-panel="preview"]');
  const address = preview.getByRole("textbox", { name: "Preview address" });
  const show = preview.getByRole("button", { name: "Show", exact: true });
  await expect(address).toBeInViewport({ ratio: 1 });
  await expect(show).toBeInViewport({ ratio: 1 });
  const [field, button] = [(await address.boundingBox())!, (await show.boundingBox())!];
  expect(button.y).toBeLessThan(field.y + field.height);
  expect(button.x).toBeGreaterThanOrEqual(field.x + field.width);
  const usage = page.locator('.rail .panel[data-panel="usage"]');
  await expect(usage.getByText("No budgets yet", { exact: true })).toBeInViewport({ ratio: 0.95 });
  // One line: the hint no longer ends at "Settings →".
  const hint = usage.getByText("Add them in Settings → Budgets.", { exact: true });
  expect(await hint.evaluate((element) => element.getClientRects().length === 1 && element.getBoundingClientRect().height < 2 * Number.parseFloat(getComputedStyle(element).lineHeight))).toBe(true);
});

test("an error beside an empty state is never left out: the body scrolls to it", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await openApp(page);
  const preview = page.locator('.rail .panel[data-panel="preview"]');
  const address = preview.getByRole("textbox", { name: "Preview address" });
  await address.fill("https://example.com");
  await address.press("Enter");
  const alert = preview.getByRole("alert");
  await expect(alert).toBeAttached();
  // Focus elsewhere: the notice is the only copy of the error, so it is not moved outside the clip.
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).focus();
  const body = page.locator("#panel-body-preview");
  await expect(body).toHaveAttribute("tabindex", "0");
  await alert.scrollIntoViewIfNeeded();
  // Most of it at once: the notice can be a little taller than a stacked panel's body, which then scrolls over it.
  await expect(alert).toBeInViewport({ ratio: 0.8 });
  expect(await body.evaluate((element) => element.scrollTop)).toBeGreaterThan(0);
});

test("panels with content cut nothing but at the edge of a body that scrolls, at every window size", async ({ page, daemon }) => {
  fakeReview(daemon, "s1");
  daemon.models = MODEL_TABLE;
  const local = fakeLocalModels(daemon);
  local.on = true;
  local.runtimeInstalled = true;
  local.models = [localModel("tiny-on", false)];
  daemon.on("system.resources", () => ({
    taken_at_ms: 0,
    cpu: { total_percent: 12, per_core: [10, 14] },
    memory: { ram_used_bytes: 5 * GIB, ram_total_bytes: 8 * GIB, swap_used_bytes: 0, swap_total_bytes: 0 },
    gpus: [],
    processes: [],
    local_models: [],
    endpoints: [],
    units: [{ class: "command", name: "cargo", session_id: "s1", memory_bytes: GIB, memory_cap_bytes: 4 * GIB, processes: 3, background: true, lingering: false }],
    watchdog_events: [],
  }));
  daemon.on("worktrees.list", () => ({
    worktrees: [
      { path: "/work/demo", repo: "/work/demo", branch: "main", ahead: 0, behind: 0, dirty: false, bytes: 0, bytes_capped: false, main: true, owner: { kind: "external" }, environment_id: "env-demo" },
      { path: "/work/demo-trees/abc", repo: "/work/demo", branch: "imperium/abc", base: "main", ahead: 0, behind: 0, dirty: true, bytes: 12 * 1024 ** 2, bytes_capped: false, main: false, owner: { kind: "session", session_id: "s1" }, environment_id: "env-demo" },
    ],
  }));
  await page.setViewportSize({ width: 1440, height: 900 });
  await openApp(page);
  await expect(page.locator('.rail .panel[data-panel="review"]').getByRole("list", { name: "Changed files" })).toBeAttached();
  await expectWholeAtEverySize(page);
});
