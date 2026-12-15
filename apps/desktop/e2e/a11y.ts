// The accessibility pass: axe-core over the page as a journey left it. A violation axe rates
// serious or critical fails the journey unless KNOWN_VIOLATIONS lists it: the rule, on the
// elements (and, where given, in the journeys) that break it today, each assigned to the stage of
// the UI plan that fixes it. The same rule broken by any other element fails.
//
// axe cannot judge text over a `backdrop-filter` or a gradient (it reports those as incomplete),
// so the pass runs in reduced-transparency mode; contrast on glass is `tokenContrast.test.ts`'s.

import { AxeBuilder } from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";

/** WCAG 2.1 A and AA, the level the plan's goal 2 names. */
const TAGS = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"];

export type Violation = {
  /** The axe rule, such as `color-contrast`. */
  rule: string;
  impact: string;
  help: string;
  /** Every element that breaks the rule, as axe's selector for it. */
  targets: string[];
};

export type KnownViolation = {
  rule: string;
  /** The elements that break the rule today: axe's selector for each must match one of these. */
  targets: RegExp[];
  /** The journeys it is known in; any place when absent. */
  where?: string[];
  stage: string;
  what: string;
};

/**
 * The serious and critical violations `experimental` has today, each assigned to the stage that
 * fixes it. An entry covers only the elements it names: the same rule broken elsewhere fails the
 * journey that finds it, as does any rule not listed. Remove an entry when its stage lands.
 */
export const KNOWN_VIOLATIONS: KnownViolation[] = [
  {
    rule: "scrollable-region-focusable",
    targets: [/^#panel-body-(agents|review|telemetry|resources|preview|browser)$/],
    stage: "UIX/3",
    what: "the scrolling bodies of the side panels (Agents, Review, Telemetry, Resources, Preview, Browser) cannot be focused, so the keyboard cannot scroll them",
  },
  {
    rule: "label-content-name-mismatch",
    targets: [/^\.jump-latest$/],
    stage: "UIX/4",
    what: "Jump to latest shows a count of new items that its accessible name words differently",
  },
  {
    rule: "nested-interactive",
    targets: [/^summary$/],
    where: ["J9"],
    stage: "UIX/5",
    what: "a changed file's row in the Review panel puts its Accept and Reject buttons inside the <summary> that folds it",
  },
];

/**
 * Finishes every running finite animation (such as the drawer's `rise-in`, which fades from opacity 0)
 * so axe measures resting colours: a frame caught mid-fade blends the text into its background and
 * reports a contrast failure the settled page does not have. Endless ones (pulse, spin) are left alone.
 */
async function settleAnimations(page: Page): Promise<void> {
  await page.evaluate(() => {
    for (const animation of document.getAnimations()) {
      if (animation.effect?.getComputedTiming().iterations !== Infinity) animation.finish();
    }
  });
}

/** The serious and critical violations on the page now. */
export async function seriousViolations(page: Page): Promise<Violation[]> {
  await settleAnimations(page);
  const results = await new AxeBuilder({ page }).withTags(TAGS).analyze();
  return results.violations
    .filter((violation) => violation.impact === "serious" || violation.impact === "critical")
    .map((violation) => ({
      rule: violation.id,
      impact: violation.impact ?? "",
      help: violation.help,
      targets: violation.nodes.map((node) => node.target.join(" ")),
    }));
}

/** The known entry that covers `target` breaking `rule` in `where`, if any. */
function knownFor(rule: string, target: string, where: string, known: KnownViolation[]): KnownViolation | undefined {
  return known.find(
    (entry) => entry.rule === rule && (!entry.where || entry.where.includes(where)) && entry.targets.some((pattern) => pattern.test(target)),
  );
}

/** Splits what was found in `where` into what the known list covers and what it does not, element by element. */
export function sortViolations(
  found: Violation[],
  where: string,
  known: KnownViolation[] = KNOWN_VIOLATIONS,
): { unknown: Violation[]; covered: { violation: Violation; entry: KnownViolation }[] } {
  const unknown: Violation[] = [];
  const covered: { violation: Violation; entry: KnownViolation }[] = [];
  for (const violation of found) {
    const fresh = violation.targets.filter((target) => !knownFor(violation.rule, target, where, known));
    if (fresh.length > 0) unknown.push({ ...violation, targets: fresh });
    const entry = violation.targets.map((target) => knownFor(violation.rule, target, where, known)).find((one) => one !== undefined);
    if (entry) covered.push({ violation, entry });
  }
  return { unknown, covered };
}

/**
 * Fails on a serious or critical violation the known list does not cover. The known ones found
 * are recorded on the test (annotation `known violation`), so a run lists what is still open.
 */
export async function expectAccessible(page: Page, where: string, known: KnownViolation[] = KNOWN_VIOLATIONS): Promise<void> {
  const { unknown, covered } = sortViolations(await seriousViolations(page), where, known);
  for (const { violation, entry } of covered) {
    test.info().annotations.push({
      type: "known violation",
      description: `${where}: ${violation.rule} (${violation.impact}, ${violation.targets.length}) → ${entry.stage}: ${entry.what}`,
    });
  }
  expect(unknown, `${where}: serious or critical accessibility violations not in the known list`).toEqual([]);
}
