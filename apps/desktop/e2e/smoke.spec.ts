import { expect, test } from "./fixtures.ts";

test("the app shows the fake daemon's session and the Preview panel", async ({ page, daemon }) => {
  await page.goto("/");
  await expect(page.getByRole("button", { name: /Fix the parser/ }).first()).toBeVisible();
  await expect(page.getByLabel("Preview address")).toBeVisible();
  expect(daemon.calls.map((call) => call.method)).toContain("system.handshake");
  // Everything the app asked at start has an answer in the fake: a new boot call must be added there.
  const known = new Set(daemon.registered());
  expect(daemon.calls.filter((call) => !known.has(call.method)).map((call) => call.method)).toEqual([]);
  // And no native command went unanswered by the stand-in (read at the end, after the app settled).
  expect(await page.evaluate(() => (window as unknown as { __unhandledCommands: string[] }).__unhandledCommands)).toEqual([]);
});

// Positive control, on the same daemon-driven page: it asserts what the page does not show with a
// check that does not throw when it holds, beside one for what it does show. A harness that found
// everything, or nothing, would fail one of the two.
test("positive control: what the daemon supplied is found and what it did not is absent", async ({ page }) => {
  await page.goto("/");
  await expect(page.getByText("Fix the parser").first()).toBeVisible();
  await expect(page.getByText("Settled by no one")).toHaveCount(0);
});
