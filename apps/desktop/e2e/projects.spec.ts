// The merged sidebar list (UX-PROJECTS): each environment is a project with its sessions nested
// under it, "Unsorted" holds the rest, and a layout saved with the two old panels opens with the one.

import type { SessionSearchResult } from "@imperium/protocol";

import { expectAccessible } from "./a11y.ts";
import { fakeSession } from "./fake-daemon.ts";
import { expect, test } from "./fixtures.ts";
import { openApp, panel } from "./journeys/journey.ts";
import { reduceTransparency } from "./transparency.ts";

test("one list: each environment is a project with its sessions under it, and the two old panels are gone", async ({ page }) => {
  await openApp(page);
  const projects = panel(page, "Projects");
  await expect(projects.getByRole("list", { name: "Projects" }).getByRole("button", { name: "demo", exact: true })).toBeVisible();
  await expect(projects.getByRole("list", { name: "Sessions in demo" }).getByRole("button", { name: /Fix the parser/ }).first()).toBeVisible();
  await expect(panel(page, "Sessions")).toHaveCount(0);
  await expect(panel(page, "Environments")).toHaveCount(0);
});

test("a session with no environment sits under Unsorted", async ({ page, daemon }) => {
  daemon.sessions = [fakeSession("s1", "Fix the parser"), { ...fakeSession("s2", "Loose notes", "/elsewhere"), environment_id: null }];
  await openApp(page);
  const unsorted = panel(page, "Projects").getByRole("list", { name: "Sessions in Unsorted" });
  await expect(unsorted.getByRole("button", { name: /Loose notes/ }).first()).toBeVisible();
  await expect(unsorted.getByRole("button", { name: /Fix the parser/ })).toHaveCount(0);
});

test("a new session starts from the merged list", async ({ page }) => {
  await openApp(page);
  await panel(page, "Projects").getByRole("button", { name: "New session" }).click();
  await expect(panel(page, "Session").getByRole("heading", { name: "New session" })).toBeVisible();
});

test("a new environment is asked for from the merged list", async ({ page }) => {
  await openApp(page);
  await panel(page, "Projects").getByRole("button", { name: "New environment" }).click();
  await expect(page.getByRole("dialog", { name: "New environment" })).toBeVisible();
});

test("a session is renamed from its row", async ({ page, daemon }) => {
  await openApp(page);
  const projects = panel(page, "Projects");
  await projects.getByRole("button", { name: "More for Fix the parser" }).click();
  await page.getByRole("menuitem", { name: "Rename" }).click();
  await projects.getByRole("textbox", { name: "Session title" }).fill("Fix the lexer");
  await page.keyboard.press("Enter");
  await expect.poll(() => daemon.called("session.control")).toContainEqual(expect.objectContaining({ action: "rename", title: "Fix the lexer" }));
  await expect(projects.getByRole("button", { name: "More for Fix the lexer" })).toBeVisible();
});

test("an archived session moves to the Archived group", async ({ page }) => {
  await openApp(page);
  const projects = panel(page, "Projects");
  await projects.getByRole("button", { name: "More for Fix the parser" }).click();
  await page.getByRole("menuitem", { name: "Archive", exact: true }).click();
  await expect(projects.getByRole("list", { name: "Sessions in demo" })).toHaveCount(0);
  await projects.getByText("Archived").click();
  await expect(projects.getByRole("list", { name: "Archived sessions" }).getByRole("button", { name: /Fix the parser/ }).first()).toBeVisible();
});

test("search covers every project and opening a hit unfolds its project", async ({ page, daemon }) => {
  daemon.sessions = [fakeSession("s1", "Fix the parser"), { ...fakeSession("s2", "Loose notes", "/elsewhere"), environment_id: null }];
  daemon.on(
    "session.search",
    (): SessionSearchResult => ({
      hits: [
        {
          session_id: "s2",
          title: "Loose notes",
          environment_id: null,
          archived: false,
          kind: "user",
          event_index: 0,
          at_ms: null,
          snippet: "notes about the parser",
          highlights: [],
          score: 1,
          more: 0,
          semantic: false,
        },
      ],
      semantic: false,
    }),
  );
  await openApp(page);
  const projects = panel(page, "Projects");
  const fold = projects.getByRole("button", { name: "Sessions in Unsorted", exact: true });
  await fold.click();
  await expect(fold).toHaveAttribute("aria-expanded", "false");
  await projects.getByRole("searchbox", { name: "Search sessions" }).fill("notes");
  await projects.getByRole("list", { name: "Search results" }).getByRole("button", { name: /Loose notes/ }).click();
  await expect(panel(page, "Session").getByRole("heading", { name: "Loose notes" })).toBeVisible();
  await projects.getByRole("button", { name: "Clear search" }).click();
  await expect(fold).toHaveAttribute("aria-expanded", "true");
});

test("a folded project stays folded across a restart, and pinned sessions stay first", async ({ page, daemon }) => {
  daemon.sessions = [fakeSession("s1", "Fix the parser"), { ...fakeSession("s2", "Pinned notes"), pinned: true }];
  await openApp(page);
  const projects = panel(page, "Projects");
  const rows = projects.getByRole("list", { name: "Sessions in demo" }).getByRole("listitem");
  await expect(rows.first()).toContainText("Pinned notes");
  const fold = projects.getByRole("button", { name: "Sessions in demo", exact: true });
  await fold.click();
  await expect(fold).toHaveAttribute("aria-expanded", "false");
  await page.reload();
  await expect(fold).toHaveAttribute("aria-expanded", "false");
  await fold.click();
  await page.reload();
  await expect(fold).toHaveAttribute("aria-expanded", "true");
  await expect(rows.first()).toContainText("Pinned notes");
});

test("the keyboard alone folds, chooses and opens, and axe finds nothing serious", async ({ page }) => {
  await openApp(page);
  const projects = panel(page, "Projects");
  const fold = projects.getByRole("button", { name: "Sessions in demo", exact: true });
  await fold.focus();
  await page.keyboard.press("Enter");
  await expect(fold).toHaveAttribute("aria-expanded", "false");
  await page.keyboard.press("Enter");
  await expect(fold).toHaveAttribute("aria-expanded", "true");
  await page.keyboard.press("Tab");
  await expect(projects.getByRole("button", { name: "demo", exact: true })).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(projects.getByRole("button", { name: "More for demo" })).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(projects.getByRole("list", { name: "Sessions in demo" }).getByRole("button", { name: /Fix the parser/ }).first()).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(panel(page, "Session").getByRole("heading", { name: "Fix the parser" })).toBeVisible();
  await reduceTransparency(page);
  await expectAccessible(page, "projects");
});

test.describe("a layout saved with the two old panels", () => {
  test.use({
    store: {
      layout: {
        arrangement: [
          { id: "left", panels: ["projects", "sessions"] },
          { id: "main", panels: ["session"] },
        ],
        hidden: ["projects"],
        environment: "env-demo",
        session: "s1",
      },
    },
  });

  test("opens the merged list when either was open", async ({ page }) => {
    await openApp(page);
    await expect(panel(page, "Projects").getByRole("list", { name: "Sessions in demo" })).toBeVisible();
  });
});

test.describe("the merged list in its own window", () => {
  // A browser preview: the panel window is a popup that talks to the main window.
  test.use({ tauri: false });

  test("a project folded there is saved, and is still folded once docked", async ({ page }) => {
    await openApp(page);
    const opened = page.waitForEvent("popup");
    await panel(page, "Projects").getByRole("button", { name: "Projects options" }).click();
    await page.getByRole("menuitem", { name: "Open in its own window" }).click();
    const own = await opened;
    const fold = panel(own, "Projects").getByRole("button", { name: "Sessions in demo", exact: true });
    await fold.click();
    await expect(fold).toHaveAttribute("aria-expanded", "false");
    // Only the main window writes the layout, so the fold reaches the saved copy through it.
    await expect
      .poll(() => page.evaluate(() => JSON.parse(localStorage.getItem("imperium.store.layout") ?? "{}").collapsedProjects))
      .toEqual(["env-demo"]);
    await panel(own, "Projects").getByRole("button", { name: "Dock", exact: true }).click();
    await expect(panel(page, "Projects").getByRole("button", { name: "Sessions in demo", exact: true })).toHaveAttribute("aria-expanded", "false");
  });
});
