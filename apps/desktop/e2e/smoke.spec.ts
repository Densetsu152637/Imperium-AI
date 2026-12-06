import { expect, test } from "./fixtures.ts";

test("the app starts against the fake daemon and shows a session and the Preview panel", async ({ page, daemon }) => {
  await page.goto("/");
  await expect(page.getByText("Fix the parser").first()).toBeVisible();
  await expect(page.getByLabel("Preview address")).toBeVisible();
  expect(daemon.calls.map((call) => call.method)).toContain("system.handshake");
  expect(await page.evaluate(() => (window as unknown as { __unhandledCommands: string[] }).__unhandledCommands)).toEqual([]);
});

// Positive control: this asserts something the smoke page does not show, so it must fail. If the
// suite ever reported it as passing, the harness would be passing everything.
test.fail("positive control: a page the app never shows is not found", async ({ page }) => {
  await page.goto("/");
  await expect(page.getByText("Settled by no one").first()).toBeVisible({ timeout: 3000 });
});
