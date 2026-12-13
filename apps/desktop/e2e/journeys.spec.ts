// The usability journeys of the UI plan as browser checks on the fake daemon (see
// journeys/journey.ts). Each runs to its end state.

import { expect, test } from "./fixtures.ts";
import { JOURNEYS } from "./journeys/index.ts";

/** The app's own default arrangement, with the demo environment and its session selected. */
const LAYOUT = { environment: "env-demo", session: "s1" };

// The plan's first window size, in the default theme (dark).
test.use({ viewport: { width: 1440, height: 900 }, colorScheme: "dark" });

for (const journey of JOURNEYS) {
  test.describe(journey.id, () => {
    test.use({ store: { layout: LAYOUT, ...journey.store } });
    test(`${journey.id}: ${journey.title}`, async ({ page, daemon, native }) => {
      const errors: string[] = [];
      page.on("pageerror", (error) => errors.push(String(error)));
      page.on("console", (message) => {
        if (message.type() === "error") errors.push(message.text());
      });
      await journey.run({ page, daemon, native });
      expect(errors.filter((error) => !(journey.expectedErrors ?? []).some((known) => known.test(error)))).toEqual([]);
    });
  });
}
