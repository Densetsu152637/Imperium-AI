// The Markdown preview (plan 66, stage E5) on the fake daemon, with a hostile fixture: raw HTML,
// script links and remote images stay text or inert, with no dialog and no request to the
// sentinel host; a scan of the preview's subtree finds only allowed elements, no anchor, no event
// handler or style attribute, no source other than a served data image and no id without the
// preview's prefix. Images: a remote one is a placeholder, a local PNG shows, a text file named
// .png and an SVG do not, and of 60 images at most 50 load, only those near the view before
// scrolling. Links: https opens only after the confirmation with the exact address, a relative .md
// opens that file, a footnote reference jumps to its note. A changed file updates the preview, a
// click in the preview moves the source to that line, and the source and preview scroll together.
// Selects by role and accessible name, except the DOM scan, which reads the subtree itself.

import type { Locator, Page } from "@playwright/test";

import { expectAccessible } from "./a11y.ts";
import { FakeFiles, PIXEL_PNG } from "./fake-files.ts";
import { expect, test } from "./fixtures.ts";
import { openApp, panel } from "./journeys/journey.ts";
import { captureMatrix } from "./matrix.ts";
import { expectReducedTransparency, reduceTransparency } from "./transparency.ts";

test.use({ viewport: { width: 1440, height: 900 }, colorScheme: "dark" });

const GUIDE = [
  "# Guide",
  "",
  "<script>window.__pwned = 1; alert('pwned')</script>",
  "",
  "Inline <img src=x onerror=\"window.__pwned = 2\"> and <a href=\"javascript:window.__pwned = 3\">raw link</a>.",
  "",
  '<iframe src="http://sentinel.invalid/frame"></iframe>',
  "",
  "<style>body { display: none }</style>",
  "",
  "A [script link](javascript:window.__pwned=4) and [spelled](JaVaScRiPt&#58;window.__pwned=5) and [data](data:text/html,x).",
  "",
  "Read [the other guide](./other.md), see [the site](https://example.com/docs?x=1), or [the setup](#setup).",
  "",
  "Remote: ![remote](http://sentinel.invalid/pixel.png)",
  "",
  "Local: ![pixel](./pixel.png) Fake: ![fake](./fake.png) Vector: ![vector](./logo.svg)",
  "",
  String.raw`Shares: ![unc](\\\\sentinel.invalid\share\a.png) ![fileimg](file://sentinel.invalid/share/a.png) ![netimg](//sentinel.invalid/share/a.png)`,
  "",
  "Out: [vb](vbscript:msgbox(1)) [climb](../../../../sentinel.invalid/share/x.md) [drive](x/../C:/Windows/win.ini) [share](file://sentinel.invalid/share/x.md)",
  "",
  "A claim with a note.[^1]",
  "",
  ...Array.from({ length: 40 }, (_, index) => `Filler paragraph ${index + 1} so the preview scrolls.\n`),
  "## Setup",
  "",
  "Run the installer.",
  "",
  "[^1]: The note itself.",
  "",
].join("\n");

const OTHER = "# Other guide\n\nThe second file.\n";

const GALLERY = Array.from({ length: 60 }, (_, index) => `![shot ${index}](./shots/${index}.png)\n\n${"Text between images.\n\n".repeat(6)}`).join("");


function seed(daemon: ConstructorParameters<typeof FakeFiles>[0]): FakeFiles {
  const files = new FakeFiles(daemon)
    .set("docs/guide.md", { kind: "text", text: GUIDE })
    .set("docs/other.md", { kind: "text", text: OTHER })
    .set("docs/gallery.md", { kind: "text", text: GALLERY })
    .set("docs/pixel.png", { kind: "image", size: 70, mime: "image/png", data: PIXEL_PNG })
    .set("docs/fake.png", { kind: "text", text: "not an image\n" })
    .set("docs/logo.svg", { kind: "text", text: '<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>' });
  for (let index = 0; index < 60; index++) files.set(`docs/shots/${index}.png`, { kind: "image", size: 70, mime: "image/png", data: PIXEL_PNG });
  return files;
}

async function openFiles(page: Page): Promise<Locator> {
  const files = panel(page, "Files");
  await page.keyboard.press("ControlOrMeta+k");
  const palette = page.getByRole("dialog", { name: "Command palette" });
  await palette.getByRole("combobox", { name: "Search commands" }).fill("Open Files");
  await palette.getByRole("option", { name: /Open Files/ }).first().click();
  await expect(files).toBeVisible();
  return files;
}

async function quickOpen(page: Page, files: Locator, query: string, name: RegExp): Promise<void> {
  await files.getByRole("combobox", { name: "Find a file" }).fill(query);
  await page.getByRole("listbox", { name: "Matching files" }).getByRole("option", { name }).click();
}

const preview = (files: Locator, name: string): Locator => files.getByRole("document", { name: `Preview of ${name}` });

/** What the DOM scan found against the rules: an empty list when the preview is clean. */
async function scanPreview(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const allowed = new Set(
      "h1 h2 h3 h4 h5 h6 p em strong del ul ol li input table thead tbody tr th td blockquote pre code hr br img section sup div span button svg path line circle rect polyline polygon g".split(" "),
    );
    const root = document.querySelector(".md-preview");
    if (!root) return ["no preview"];
    const prefix = root.querySelector("[id]")?.id.match(/^md-\d+-/)?.[0] ?? "";
    const problems: string[] = [];
    if (!prefix) problems.push("no prefixed id found");
    for (const element of [root, ...root.querySelectorAll("*")]) {
      const tag = element.tagName.toLowerCase();
      if (!allowed.has(tag)) problems.push(`element ${tag}`);
      if (tag === "a") problems.push("an anchor");
      for (const attribute of element.getAttributeNames()) {
        if (/^on/i.test(attribute)) problems.push(`${tag} ${attribute}`);
        if (attribute === "style") problems.push(`${tag} style`);
        if (attribute === "href" || attribute === "xlink:href" || attribute === "action" || attribute === "formaction") problems.push(`${tag} ${attribute}`);
      }
      const src = element.getAttribute("src");
      if (src !== null && !src.startsWith("data:image/png;base64,")) problems.push(`${tag} src ${src}`);
      if (element.id && !element.id.startsWith(prefix)) problems.push(`id ${element.id}`);
    }
    return problems;
  });
}

test("Markdown preview: a hostile file renders inert, images and links follow the rules", async ({ page, daemon, native }) => {
  const fake = seed(daemon);
  // Nothing in a preview asks Imperium Core where an outside path lies.
  const located: unknown[] = [];
  daemon.on("files.locate", (params) => {
    located.push(params);
    throw new Error("not in the session's folders");
  });
  native.on("open_external", () => null);
  const dialogs: string[] = [];
  const requests: string[] = [];
  page.on("dialog", (dialog) => {
    dialogs.push(dialog.message());
    void dialog.dismiss();
  });
  page.on("request", (request) => requests.push(request.url()));
  await openApp(page);
  const files = await openFiles(page);

  await quickOpen(page, files, "guide", /guide\.md/);
  const shown = preview(files, "guide.md");
  await expect(shown.getByRole("heading", { name: "Guide", level: 1 })).toBeVisible();
  // The source stays read-only beside it.
  await expect(files.getByRole("textbox", { name: "Contents of guide.md" })).toHaveAttribute("aria-readonly", "true");
  await expect(files.getByRole("button", { name: "Preview" })).toHaveAttribute("aria-pressed", "true");

  // Raw HTML is text; script links are text that explains itself.
  await expect(shown.getByText("<script>window.__pwned = 1; alert('pwned')</script>")).toBeVisible();
  await expect(shown.getByText(/<iframe src="http:\/\/sentinel\.invalid\/frame">/)).toBeVisible();
  await expect(shown.getByRole("button", { name: "script link" })).toHaveCount(0);
  await shown.getByText("script link").hover();
  await expect(page.getByRole("tooltip")).toContainText("do not open");
  await expect(shown.getByRole("button", { name: "spelled" })).toHaveCount(0);
  await expect(shown.getByRole("button", { name: "data" })).toHaveCount(0);

  // Images: remote is a placeholder, local PNG shows, a text file named .png and an SVG do not.
  await expect(shown.getByText("Remote image not loaded: remote (sentinel.invalid)")).toBeVisible();
  await expect(shown.getByRole("img", { name: "pixel" })).toHaveAttribute("src", /^data:image\/png;base64,/);
  await expect(shown.getByText(/Image not shown: fake\./)).toBeVisible();
  await expect(shown.getByText(/Image not shown: vector\. SVG images are not shown/)).toBeVisible();
  expect(fake.reads.some((read) => read.path === "docs/logo.svg")).toBe(false);
  // UNC, file and network-path images are refused before any read.
  for (const name of ["unc", "fileimg", "netimg"]) await expect(shown.getByText(new RegExp(`Image not shown: ${name}\\.`))).toBeVisible();
  // Script, outside-the-root, drive and file links are text, not buttons; none reaches Imperium Core.
  for (const name of ["vb", "climb", "drive", "share"]) {
    await expect(shown.getByRole("button", { name, exact: true })).toHaveCount(0);
    await expect(shown.getByText(name, { exact: true })).toBeVisible();
  }
  expect(fake.reads.every((read) => read.path.startsWith("docs/"))).toBe(true);

  // The DOM scan.
  expect(await scanPreview(page)).toEqual([]);
  expect(await page.evaluate(() => (window as unknown as { __pwned?: number }).__pwned)).toBeUndefined();

  // An anchor scrolls the preview to its heading; a footnote reference jumps to its note.
  await shown.getByRole("button", { name: "the setup" }).click();
  await expect(shown.getByRole("heading", { name: "Setup" })).toBeInViewport();
  await shown.getByRole("button", { name: "Footnote 1" }).click();
  await expect(page.locator(":focus")).toContainText("The note itself.");

  // A web link opens only after the confirmation, with the exact address.
  await shown.getByRole("button", { name: "the site" }).click();
  const confirm = page.getByRole("dialog", { name: "Open link" });
  await expect(confirm).toContainText("https://example.com/docs?x=1");
  await expect(confirm).toContainText("example.com");
  expect(native.calls.filter((call) => call.command === "open_external")).toEqual([]);
  await confirm.getByRole("button", { name: "Cancel" }).click();
  await expect(confirm).toHaveCount(0);
  expect(native.calls.filter((call) => call.command === "open_external")).toEqual([]);
  await shown.getByRole("button", { name: "the site" }).click();
  await confirm.getByRole("button", { name: "Open in browser" }).click();
  await expect.poll(() => native.calls.filter((call) => call.command === "open_external").map((call) => call.args.url)).toEqual(["https://example.com/docs?x=1"]);

  expect(dialogs).toEqual([]);
  expect(located).toEqual([]);
  expect(requests.filter((url) => url.includes("sentinel.invalid"))).toEqual([]);

  // The end state is accessible in reduced transparency.
  await reduceTransparency(page);
  await expectReducedTransparency(page);
  await expectAccessible(page, "markdown preview");

  // A relative .md link opens that file.
  await shown.getByRole("button", { name: "the other guide" }).click();
  await expect(preview(files, "other.md").getByRole("heading", { name: "Other guide" })).toBeVisible();
  await expect(files.getByRole("textbox", { name: "Contents of other.md" })).toBeVisible();
});

test("Markdown preview: a link into another folder of the session opens through files.locate; one into no folder stays text", async ({ page, daemon }) => {
  const fake = seed(daemon);
  fake.roots.push({ index: 1, label: "shared", path: "/work/shared", kind: "folder" });
  fake.set("notes.md", { kind: "text", text: "# Shared notes\n" });
  fake.set("docs/links.md", { kind: "text", text: "[shared notes](../../shared/notes.md) and [nowhere](../../elsewhere/x.md)\n" });
  const located: string[] = [];
  daemon.on("files.locate", (params) => {
    const path = (params as { path: string }).path;
    located.push(path);
    if (path === "/work/shared/notes.md") return { root: 1, path: "notes.md" };
    throw new Error("not inside any folder of this session");
  });
  await openApp(page);
  const files = await openFiles(page);
  await quickOpen(page, files, "links", /links\.md/);
  const shown = preview(files, "links.md");
  // Into no folder of the session: text, and nothing is asked.
  await expect(shown.getByRole("button", { name: "nowhere" })).toHaveCount(0);
  await expect(shown.getByText("nowhere", { exact: true })).toBeVisible();
  await shown.getByRole("button", { name: "shared notes" }).click();
  await expect(preview(files, "notes.md").getByRole("heading", { name: "Shared notes" })).toBeVisible();
  expect(located).toEqual(["/work/shared/notes.md"]);
});

test("Markdown preview: follows changes, moves the source to a clicked line, scrolls with it, and toggles", async ({ page, daemon }) => {
  const fake = seed(daemon);
  await openApp(page);
  const files = await openFiles(page);
  await quickOpen(page, files, "other", /other\.md/);
  const shown = preview(files, "other.md");
  await expect(shown.getByText("The second file.")).toBeVisible();

  // The file changes (an agent's edit, read again on focus): the preview follows.
  fake.set("docs/other.md", { kind: "text", text: "# Other guide\n\nThe second file, changed.\n\nA new line.\n" });
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await expect(shown.getByText("The second file, changed.")).toBeVisible();

  // A click on a block brings the source to its line and marks it.
  await shown.getByText("A new line.").click();
  await expect(files.locator(".files-target-line")).toContainText("A new line.");

  // Hiding the preview leaves the source alone; showing it again brings it back.
  const toggle = files.getByRole("button", { name: "Preview" });
  await toggle.click();
  await expect(toggle).toHaveAttribute("aria-pressed", "false");
  await expect(shown).toHaveCount(0);
  await toggle.click();
  await expect(shown).toBeVisible();
});

test("Markdown preview: of 60 images at most 50 load, lazily, and the source scrolls with the preview", async ({ page, daemon }, testInfo) => {
  const fake = seed(daemon);
  await openApp(page);
  const files = await openFiles(page);
  await quickOpen(page, files, "gallery", /gallery\.md/);
  const shown = preview(files, "gallery.md");
  await expect(shown.getByRole("img", { name: "shot 0" })).toBeVisible();
  const imageReads = () => fake.reads.filter((read) => read.path.startsWith("docs/shots/")).length;
  // Only the images near the view load before scrolling.
  await expect.poll(imageReads).toBeGreaterThan(0);
  expect(imageReads()).toBeLessThan(20);

  // Scrolling the preview scrolls the source with it.
  const scroller = files.locator(".files-viewer .cm-scroller");
  expect(await scroller.evaluate((element) => element.scrollTop)).toBe(0);
  // A screen at a time, so every image passes through the view. Each step waits until the page
  // has drawn it, not for a fixed pause: an image is noticed (IntersectionObserver) once per drawn
  // frame, and a frame can outlast any pause (WebKit paints the backdrop on the processor: three
  // steps of 20 ms fitted inside one frame, and an image crossed the view unseen).
  for (let step = 0; step < 400; step++) {
    const atEnd = await shown.evaluate(async (element) => {
      element.scrollBy(0, element.clientHeight);
      // The second frame starts after the first has been drawn and its intersections taken.
      await new Promise<void>((drawn) => requestAnimationFrame(() => requestAnimationFrame(() => drawn())));
      return element.scrollTop + element.clientHeight >= element.scrollHeight - 1;
    });
    if (atEnd) break;
  }
  await expect.poll(() => scroller.evaluate((element) => element.scrollTop)).toBeGreaterThan(0);

  // At most 50 images are read; the rest say why they are not shown.
  await expect(shown.getByText(/Not loaded: a preview shows at most 50 images\./).first()).toBeVisible();
  expect(imageReads()).toBe(50);
  await expect(shown.getByText(/Not loaded: a preview shows at most 50 images\./)).toHaveCount(10);

  await captureMatrix(page, testInfo, "markdown-preview");
});

test("a tooltip leaves with its element when the element is scrolled out of its pane, not only out of the window", async ({ page, daemon }) => {
  seed(daemon);
  await openApp(page);
  const files = await openFiles(page);
  await quickOpen(page, files, "guide", /guide\.md/);
  const shown = preview(files, "guide.md");
  await expect(shown.getByRole("heading", { name: "Guide", level: 1 })).toBeVisible();
  // Keyboard focus shows the blocked link's tooltip at once; the pointer plays no part.
  const link = shown.getByText("script link");
  await page.keyboard.press("Shift");
  await link.focus();
  await expect(page.getByRole("tooltip")).toContainText("do not open");
  // The pane scrolls the link out of its own box while the pane itself stays in the window.
  await shown.evaluate((pane) => {
    const target = pane.querySelector(".md-link-blocked")!;
    pane.scrollTop += target.getBoundingClientRect().bottom - pane.getBoundingClientRect().top + 40;
  });
  await expect(shown).toBeInViewport();
  await expect(page.getByRole("tooltip")).toHaveCount(0);
});
