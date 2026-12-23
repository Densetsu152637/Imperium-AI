// Links between the panes (stage 8 of the terminal and file panes plan) on the fake daemon: a file
// a reply names opens in the Files panel at its line; one outside the session's folders does not
// open and says why, a link inside them that leads out included; a Review row opens its file at the
// first changed line; and the Files panel's *Show diff* opens the Review panel at the file's first
// changed line, in the stack of every default panel and at the smallest supported window.

import type { Page } from "@playwright/test";

import { expectAccessible } from "./a11y.ts";
import type { FakeDaemon } from "./fake-daemon.ts";
import { fakeReview } from "./fake-data.ts";
import { FakeFiles } from "./fake-files.ts";
import { expect, LAYOUT, test } from "./fixtures.ts";
import { openApp, panel } from "./journeys/journey.ts";

/** Files, Terminal and Review start closed, so a link has to open the panel it leads to; every other panel is open. */
const CLOSED = { hidden: ["files", "terminal", "review"], introduced: ["files", "terminal"] };

test.use({
  viewport: { width: 1440, height: 900 },
  colorScheme: "dark",
  // Every panel this arrangement does not place is stacked in one column with the session.
  store: { layout: { ...LAYOUT, ...CLOSED } },
});

const lines = (name: string): string => Array.from({ length: 60 }, (_, at) => `// ${name} line ${at + 1}\n`).join("");

const seed = (daemon: FakeDaemon): FakeFiles =>
  new FakeFiles(daemon)
    .set("src/lib.rs", { kind: "text", text: lines("lib") })
    .set("src/parser.rs", { kind: "text", text: lines("parser") })
    .set("notes/scratch.md", { kind: "text", text: "scratch notes\n" });

/** A session whose one reply is `reply`. */
function replies(daemon: FakeDaemon, reply: string): void {
  daemon.on("session.subscribe", () => ({
    history: [
      { agent_id: "root", event: { type: "turn_started", text: "Where is it?" } },
      { agent_id: "root", event: { type: "text_delta", text: reply } },
      { agent_id: "root", event: { type: "turn_completed", usage: { prompt_tokens: 1, completion_tokens: 1, cached_tokens: 0 }, cost_usd: 0, steps: 1 } },
    ],
  }));
}

/** The line the viewer marks as the one asked for. */
const targetLine = (page: Page) => panel(page, "Files").locator(".files-target-line");

test("a transcript link opens the file at its line: in prose, in inline code and as a Markdown link", async ({ page, daemon }) => {
  seed(daemon);
  replies(
    daemon,
    "The cause is in src/lib.rs:12. See `src/parser.rs:20:3` and [the last line](src/lib.rs#L60).\n\nThe server listens on example.com:8080 and src/gone.rs:4 was removed.\n\n```\nsrc/lib.rs:7\n```\n",
  );
  await openApp(page);
  const session = panel(page, "Session");
  await expect(panel(page, "Files")).toHaveCount(0);

  await session.getByRole("button", { name: "src/lib.rs:12", exact: true }).click();
  await expect(targetLine(page)).toHaveText("// lib line 12");

  await session.getByRole("button", { name: "src/parser.rs:20:3", exact: true }).click();
  await expect(targetLine(page)).toHaveText("// parser line 20");

  await session.getByRole("button", { name: "the last line", exact: true }).click();
  await expect(targetLine(page)).toHaveText("// lib line 60");

  // What names no file of the session, and what stands in a code block, stays text.
  await expect.poll(() => daemon.called<{ files: { path: string }[] }>("files.stat").map((call) => call.files[0].path)).toContain("src/gone.rs");
  for (const name of ["example.com:8080", "src/gone.rs:4", "src/lib.rs:7"]) {
    await expect(session.getByText(name)).toBeVisible();
    await expect(session.getByRole("button", { name, exact: true })).toHaveCount(0);
  }
  await expectAccessible(page, "links");
});

test("a link outside the session's folders does not open and says why, wherever its spelling points", async ({ page, daemon }) => {
  seed(daemon).link("src/escape.rs", "/etc/passwd");
  replies(daemon, "Look at /etc/passwd:3, ../other/secret.rs:1 and src/escape.rs:2, but src/lib.rs:12 is fine.");
  await openApp(page);
  const session = panel(page, "Session");
  // The last link is placed after the others, so by now each has its answer.
  await expect(session.getByRole("button", { name: "src/lib.rs:12", exact: true })).toBeVisible();

  for (const name of ["/etc/passwd:3", "../other/secret.rs:1", "src/escape.rs:2"]) {
    await expect(session.getByRole("button", { name, exact: true })).toHaveCount(0);
    const text = session.getByText(name, { exact: true });
    await text.focus();
    await expect(page.getByRole("tooltip")).toContainText("This link does not open:");
    await expect(page.getByRole("tooltip")).toContainText("is not inside any folder of this session");
    await text.click();
  }
  await expect(panel(page, "Files")).toHaveCount(0);
  // The app itself looks for the project's layout file; no link was read.
  expect(daemon.called<{ path: string }>("files.read").filter((read) => !read.path.startsWith(".imperium/"))).toEqual([]);
});

test("a Review row opens the file at its first changed line", async ({ page, daemon }) => {
  seed(daemon);
  fakeReview(daemon, "s1");
  await openApp(page);
  await page.keyboard.press("ControlOrMeta+k");
  const palette = page.getByRole("dialog", { name: "Command palette" });
  await palette.getByRole("combobox", { name: "Search commands" }).fill("Open Review");
  await palette.getByRole("option", { name: /Open Review/ }).first().click();

  // The first hunk starts at line 10 with a line of context, so the first change is line 11.
  const row = panel(page, "Review").getByRole("listitem").filter({ hasText: "src/parser.rs" });
  await row.getByRole("button", { name: "Open file" }).click();
  await expect(targetLine(page)).toHaveText("// parser line 11");
  // Opening the file does not fold the row.
  await expect(row.getByText("let last = tokens.len();")).toBeVisible();
});

/** From a link in the transcript to the Files panel, and from its *Show diff* to the changed line in the Review panel. */
async function showDiff(page: Page, daemon: FakeDaemon): Promise<void> {
  seed(daemon);
  fakeReview(daemon, "s1");
  replies(daemon, "I wrote notes/scratch.md:1 and left src/lib.rs:12 alone.");
  await openApp(page);
  const session = panel(page, "Session");
  const files = panel(page, "Files");
  await expect(panel(page, "Review")).toHaveCount(0);

  // The second changed file, so its row is not merely the first one. By keyboard, so the link has
  // focus in every browser and is what a sheet gives focus back to.
  await session.getByRole("button", { name: "notes/scratch.md:1", exact: true }).press("Enter");
  await expect(files.getByText("Changed in this session")).toBeVisible();
  await files.getByRole("button", { name: "Show diff" }).click();
  const row = panel(page, "Review").getByRole("listitem").filter({ hasText: "notes/scratch.md" });
  // The changed line itself, whole, and the name of its file above it.
  await expect(row.getByText("+scratch notes")).toBeInViewport({ ratio: 1 });
  await expect(row.getByRole("button", { name: /notes\/scratch\.md/ })).toBeInViewport();
  await expect.poll(() => row.evaluate((element) => element.contains(document.activeElement))).toBe(true);
}

test("Show diff opens the Review panel at the file's first changed line", async ({ page, daemon }) => {
  await showDiff(page, daemon);
  const session = panel(page, "Session");
  const files = panel(page, "Files");
  const review = panel(page, "Review");
  const height = async (): Promise<number> => (await review.boundingBox())?.height ?? 0;

  // Twelve panels share the column: the one the link led to keeps a usable height, the others the rest.
  const led = await height();
  expect(led).toBeGreaterThanOrEqual(190);
  expect((await files.boundingBox())?.height ?? 0).toBeLessThan(led);

  // A divider of the panel, dragged by 10 px to enlarge it, moves it by 10 px: nothing snaps when the floor ends.
  const grip = await review.evaluate((element) => {
    const cell = element.parentElement;
    const below = cell?.querySelector(":scope > .divider");
    const divider = below ?? cell?.previousElementSibling?.querySelector(":scope > .divider");
    const box = divider?.getBoundingClientRect();
    return box ? { x: box.x + box.width / 2, y: box.y + box.height / 2, by: below ? 10 : -10 } : null;
  });
  expect(grip).not.toBeNull();
  await page.mouse.move(grip!.x, grip!.y);
  await page.mouse.down();
  await page.mouse.move(grip!.x, grip!.y + grip!.by, { steps: 5 });
  await page.mouse.up();
  expect(Math.abs((await height()) - led - 10)).toBeLessThanOrEqual(2);
  // The sizes are the user's now: a link to another panel leaves them alone.
  const set = await height();

  // A file the session left alone offers no diff.
  await session.getByRole("button", { name: "src/lib.rs:12", exact: true }).click();
  await expect(targetLine(page)).toHaveText("// lib line 12");
  await expect(files.getByRole("button", { name: "Show diff" })).toHaveCount(0);
  expect(Math.abs((await height()) - set)).toBeLessThanOrEqual(1);
});

test.describe("at the smallest supported window", () => {
  test.use({ viewport: { width: 560, height: 800 } });

  test("Show diff shows the changed line in the stack of every panel", async ({ page, daemon }) => {
    await showDiff(page, daemon);
  });

  test.describe("in the default arrangement", () => {
    // The side column has no room there: a link opens the panel it leads to as a sheet.
    test.use({ store: { layout: { environment: LAYOUT.environment, session: LAYOUT.session, ...CLOSED } } });

    test("Show diff shows the changed line in a sheet", async ({ page, daemon }) => {
      await showDiff(page, daemon);
      await expect(page.getByRole("dialog", { name: "Review" })).toBeVisible();
      // Esc closes the sheet, and focus goes back to the link that opened the first one, not to the page.
      await page.keyboard.press("Escape");
      await expect(page.getByRole("dialog", { name: "Review" })).toHaveCount(0);
      await expect(panel(page, "Session").getByRole("button", { name: "notes/scratch.md:1", exact: true })).toBeFocused();
    });
  });
});
