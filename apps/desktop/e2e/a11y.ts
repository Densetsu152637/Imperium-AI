// The accessibility pass: axe-core over the page as a journey left it. A violation axe rates
// serious or critical fails the journey unless it is listed in KNOWN_VIOLATIONS, where each is
// assigned to the stage of the UI plan that fixes it.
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
  /** How many elements break the rule, and the first few, as selectors. */
  count: number;
  targets: string[];
};

export type KnownViolation = { stage: string; what: string };

/**
 * The serious and critical violations `experimental` has today, by axe rule, each assigned to
 * the stage that fixes it. A rule not listed here fails the journey that finds it. Remove an
 * entry when its stage lands: `journeys.spec.ts` then fails if the rule is still broken.
 */
export const KNOWN_VIOLATIONS: Record<string, KnownViolation> = {
  "scrollable-region-focusable": {
    stage: "UIX/3",
    what: "the scrolling bodies of the side panels (Agents, Review, Telemetry, Resources, Preview) cannot be focused, so the keyboard cannot scroll them",
  },
  "label-content-name-mismatch": {
    stage: "UIX/4",
    what: "Jump to latest shows a count of new items that its accessible name words differently",
  },
  "nested-interactive": {
    stage: "UIX/5",
    what: "a changed file's row in the Review panel puts its Accept and Reject buttons inside the <summary> that folds it",
  },
};

/** The serious and critical violations on the page now. */
export async function seriousViolations(page: Page): Promise<Violation[]> {
  const results = await new AxeBuilder({ page }).withTags(TAGS).analyze();
  return results.violations
    .filter((violation) => violation.impact === "serious" || violation.impact === "critical")
    .map((violation) => ({
      rule: violation.id,
      impact: violation.impact ?? "",
      help: violation.help,
      count: violation.nodes.length,
      targets: violation.nodes.slice(0, 5).map((node) => node.target.join(" ")),
    }));
}

/**
 * Fails on a serious or critical violation that is not known. The known ones found are recorded
 * on the test (annotation `known violation`), so a run lists what is still open.
 */
export async function expectAccessible(page: Page, where: string): Promise<void> {
  const found = await seriousViolations(page);
  for (const violation of found) {
    const known = KNOWN_VIOLATIONS[violation.rule];
    if (!known) continue;
    test.info().annotations.push({
      type: "known violation",
      description: `${where}: ${violation.rule} (${violation.impact}, ${violation.count}) → ${known.stage}: ${known.what}`,
    });
  }
  expect(
    found.filter((violation) => !(violation.rule in KNOWN_VIOLATIONS)),
    `${where}: serious or critical accessibility violations`,
  ).toEqual([]);
}
