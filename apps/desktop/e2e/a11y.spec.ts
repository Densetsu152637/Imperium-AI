// The accessibility gate (a11y.ts) against a fixture page: a known violation passes only on the
// elements the known list names, and the same rule broken by another element fails (the positive
// control).

import { expect, test } from "@playwright/test";

import { KNOWN_VIOLATIONS, expectAccessible, seriousViolations, sortViolations, type KnownViolation } from "./a11y.ts";

/** A page with a button inside a button-like element, under `id`: axe's `nested-interactive`. */
const nested = (id: string): string => `<!doctype html><html lang="en"><head><title>Fixture</title></head><body><main>
  <h1>Fixture</h1>
  <div id="${id}" role="button" tabindex="0">Row <button type="button">Accept</button></div>
</main></body></html>`;

/** A known list of its own, so the control does not move when the app's list does. */
const KNOWN: KnownViolation[] = [{ rule: "nested-interactive", targets: [/^#listed$/], stage: "fixture", what: "a button inside a button" }];

test("a known violation on a listed element passes and is reported as known", async ({ page }) => {
  await page.setContent(nested("listed"));
  const found = await seriousViolations(page);
  expect(found.map((violation) => [violation.rule, violation.targets])).toEqual([["nested-interactive", ["#listed"]]]);
  await expectAccessible(page, "fixture", KNOWN);
  expect(test.info().annotations.filter((note) => note.type === "known violation")).toHaveLength(1);
});

test("the same rule on an element the list does not name fails", async ({ page }) => {
  await page.setContent(nested("new"));
  const { unknown } = sortViolations(await seriousViolations(page), "fixture", KNOWN);
  expect(unknown.map((violation) => [violation.rule, violation.targets])).toEqual([["nested-interactive", ["#new"]]]);
  await expect(expectAccessible(page, "fixture", KNOWN)).rejects.toThrow(/not in the known list/);
  // Nor does the app's own list let it through.
  await expect(expectAccessible(page, "fixture")).rejects.toThrow(/not in the known list/);
});

test("a listed element beside a new one fails for the new one only, and a journey-bound entry holds only there", () => {
  const scroll = { rule: "scrollable-region-focusable", impact: "serious", help: "", targets: ["#panel-body-review", "#transcript"] };
  const listed: KnownViolation[] = [{ rule: "scrollable-region-focusable", targets: [/^#panel-body-review$/], stage: "fixture", what: "a scroll region" }];
  expect(sortViolations([scroll], "J4", listed).unknown).toEqual([{ ...scroll, targets: ["#transcript"] }]);
  // The panel bodies are Tab stops once they clip (layout/scrollStop.ts): the app's list no longer excuses them.
  expect(sortViolations([scroll], "J4").unknown).toEqual([scroll]);
  const row = { rule: "nested-interactive", impact: "serious", help: "", targets: ["summary"] };
  const bound: KnownViolation[] = [{ rule: "nested-interactive", targets: [/^summary$/], where: ["J9"], stage: "fixture", what: "buttons inside a summary" }];
  expect(sortViolations([row], "J9", bound).unknown).toEqual([]);
  expect(sortViolations([row], "J4", bound).unknown).toEqual([row]);
  // The Review panel's file rows no longer nest their buttons (UIX/5): the app's list excuses it nowhere.
  expect(sortViolations([row], "J9").unknown).toEqual([row]);
  // A rule that is not listed at all.
  const contrast = { rule: "color-contrast", impact: "serious", help: "", targets: [".muted"] };
  expect(sortViolations([contrast], "J9").unknown).toEqual([contrast]);
  expect(KNOWN_VIOLATIONS.every((entry) => entry.targets.length > 0)).toBe(true);
});
