// *Present* (plan 66, stage E6) on the fake daemon: F5 opens a Markdown file as slides with the
// position announced, the keys move between them, Tab stays inside and Esc puts the keyboard back
// in the source at the slide's line. A hostile slide passes the preview's DOM scan, an edit to the
// file keeps the current slide, the fade is off under reduced motion, and *Full screen* puts the
// window back on leaving. The fake's files are read-only in the panel, so these are read-only files.

import type { Locator, Page } from "@playwright/test";

import { expectAccessible } from "./a11y.ts";
import { FakeFiles } from "./fake-files.ts";
import { expect, test } from "./fixtures.ts";
import { openApp, panel } from "./journeys/journey.ts";

test.use({ viewport: { width: 1440, height: 900 }, colorScheme: "dark" });

const TALK = ["# One", "", "First.", "", "---", "", "# Two", "", "Second.", "", "---", "", "# Three", "", "Third.", ""].join("\n");

const HOSTILE = [
  "# Hostile",
  "",
  "<script>window.__pwned = 1</script>",
  "",
  'Inline <img src=x onerror="window.__pwned = 2"> and <a href="javascript:window.__pwned = 3">raw link</a>.',
  "",
  '<iframe src="http://sentinel.invalid/frame"></iframe>',
  "",
  "<style>body { display: none }</style>",
  "",
  "A [script link](javascript:window.__pwned=4) and [data](data:text/html,x), [the site](https://example.com/).",
  "",
  "Remote: ![remote](http://sentinel.invalid/pixel.png)",
  "",
  "---",
  "",
  "Next.",
  "",
].join("\n");

async function present(page: Page, daemon: ConstructorParameters<typeof FakeFiles>[0], name: string, text: string): Promise<{ files: Locator; fake: FakeFiles; show: Locator }> {
  const fake = new FakeFiles(daemon).set(`docs/${name}`, { kind: "text", text });
  await openApp(page);
  const files = panel(page, "Files");
  await page.keyboard.press("ControlOrMeta+k");
  const palette = page.getByRole("dialog", { name: "Command palette" });
  await palette.getByRole("combobox", { name: "Search commands" }).fill("Open Files");
  await palette.getByRole("option", { name: /Open Files/ }).first().click();
  await files.getByRole("combobox", { name: "Find a file" }).fill(name);
  await page.getByRole("listbox", { name: "Matching files" }).getByRole("option", { name: new RegExp(name.replace(".", "\\.")) }).click();
  await expect(files.getByRole("button", { name: "Present" })).toBeVisible();
  await page.keyboard.press("F5");
  return { files, fake, show: page.getByRole("dialog", { name: `Presentation of ${name}` }) };
}

const at = (show: Locator, position: string) => expect(show.locator('p[role="status"]')).toHaveText(position);

test("F5 presents, the keys move between slides and Esc returns to the source at the slide's line", async ({ page, daemon }) => {
  const { files, show } = await present(page, daemon, "talk.md", TALK);
  await at(show, "Slide 1 of 3");
  await expect(show.getByRole("heading", { name: "One" })).toBeVisible();
  for (const [key, slide] of [
    ["ArrowRight", 2],
    ["Space", 3],
    ["ArrowLeft", 2],
    ["PageDown", 3],
    ["Home", 1],
    ["End", 3],
  ] as const) {
    await page.keyboard.press(key);
    await at(show, `Slide ${slide} of 3`);
  }
  await page.keyboard.press("2");
  await page.keyboard.press("Enter");
  await at(show, "Slide 2 of 3");
  await expectAccessible(page, "slides");

  // Tab stays inside the show, both ways round.
  for (const key of ["Tab", "Shift+Tab"]) {
    for (let step = 0; step < 8; step++) {
      await page.keyboard.press(key);
      expect(await show.evaluate((element) => element.contains(document.activeElement))).toBe(true);
    }
  }

  await page.keyboard.press("Escape");
  await expect(show).toHaveCount(0);
  await expect(files.locator(".files-viewer .cm-content")).toBeFocused();
  // The second slide starts at line 7.
  await expect(files.locator(".files-viewer .files-target-line")).toHaveText("# Two");
});

test("Tab passes a task list's disabled checkboxes, both ways round", async ({ page, daemon }) => {
  const { show } = await present(page, daemon, "tasks.md", "- [ ] open\n- [x] done\n");
  await at(show, "Slide 1 of 1");
  await expect(show.getByRole("checkbox")).toHaveCount(2);
  const exit = show.getByRole("button", { name: "Exit presentation" });
  for (const key of ["Tab", "Shift+Tab"]) {
    await exit.focus();
    await page.keyboard.press(key);
    // Round the show and back to where it started: a stuck focus never returns.
    for (let step = 0; step < 8 && !(await exit.evaluate((element) => element === document.activeElement)); step++) {
      await page.keyboard.press(key);
    }
    await expect(exit).toBeFocused();
  }
});

test("a hostile slide holds only what the preview allows", async ({ page, daemon }) => {
  const sentinel: string[] = [];
  page.on("request", (request) => request.url().includes("sentinel.invalid") && sentinel.push(request.url()));
  page.on("dialog", (dialog) => {
    throw new Error(`a dialog opened: ${dialog.message()}`);
  });
  const { show } = await present(page, daemon, "hostile.md", HOSTILE);
  await at(show, "Slide 1 of 2");
  await expect(show.getByRole("heading", { name: "Hostile" })).toBeVisible();
  await expect(show.getByText(/Remote image not loaded/)).toBeVisible();
  // The preview's scan (markdown.spec.ts), over the slide.
  const problems = await show.evaluate((dialog) => {
    const allowed = new Set(
      "h1 h2 h3 h4 h5 h6 p em strong del ul ol li input table thead tbody tr th td blockquote pre code hr br img section sup div span button svg path line circle rect polyline polygon g".split(" "),
    );
    const root = dialog.querySelector(".md-preview");
    if (!root) return ["no slide"];
    const prefix = root.querySelector("[id]")?.id.match(/^md-\d+-/)?.[0] ?? "";
    const found: string[] = [];
    if (!prefix) found.push("no prefixed id found");
    for (const element of [root, ...root.querySelectorAll("*")]) {
      const tag = element.tagName.toLowerCase();
      if (!allowed.has(tag)) found.push(`element ${tag}`);
      for (const attribute of element.getAttributeNames()) {
        if (/^on/i.test(attribute) || ["style", "href", "xlink:href", "action", "formaction"].includes(attribute)) found.push(`${tag} ${attribute}`);
      }
      const src = element.getAttribute("src");
      if (src !== null && !src.startsWith("data:image/png;base64,")) found.push(`${tag} src ${src}`);
      const id = element.getAttribute("id");
      if (id !== null && !id.startsWith(prefix)) found.push(`${tag} id ${id}`);
    }
    return found;
  });
  expect(problems).toEqual([]);
  expect(await page.evaluate(() => (window as unknown as { __pwned?: number }).__pwned)).toBeUndefined();
  expect(sentinel).toEqual([]);
});

test("an edit while presenting keeps the current slide", async ({ page, daemon }) => {
  const { fake, show } = await present(page, daemon, "talk.md", TALK);
  await at(show, "Slide 1 of 3");
  await page.keyboard.press("ArrowRight");
  await at(show, "Slide 2 of 3");
  // A slide added above, and the current one reworded: the file is read again on window focus.
  fake.set("docs/talk.md", { kind: "text", text: `# Zero\n\n---\n\n${TALK.replace("Second.", "Second, edited.")}` });
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await at(show, "Slide 3 of 4");
  await expect(show.getByText("Second, edited.")).toBeVisible();
});

const animation = (show: Locator) => show.locator('[aria-roledescription="slide"]').evaluate((slide) => getComputedStyle(slide).animationName);

test("slides fade", async ({ page, daemon }) => {
  const { show } = await present(page, daemon, "talk.md", TALK);
  await at(show, "Slide 1 of 3");
  expect(await animation(show)).toBe("fade-in");
});

test("with reduced motion there is no transition", async ({ page, daemon }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  const { show } = await present(page, daemon, "talk.md", TALK);
  await at(show, "Slide 1 of 3");
  expect(await animation(show)).toBe("none");
  expect(await show.locator('[aria-roledescription="slide"]').evaluate((slide) => getComputedStyle(slide).transitionDuration)).toBe("0s");
});

test("Full screen is the window's, and leaving the show puts it back", async ({ page, daemon, native }) => {
  let full = false;
  native.on("plugin:window|is_fullscreen", () => full);
  native.on("plugin:window|set_fullscreen", (args) => {
    full = args.value === true;
  });
  const { show } = await present(page, daemon, "talk.md", TALK);
  await at(show, "Slide 1 of 3");
  await page.keyboard.press("f");
  await expect.poll(() => full).toBe(true);
  await page.keyboard.press("Escape");
  await expect.poll(() => full).toBe(false);
});
