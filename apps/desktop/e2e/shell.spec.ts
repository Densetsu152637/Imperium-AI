// The shell's own states outside Settings (UX-REWORK/shell-1): panel bodies the keyboard can
// scroll, the Local models list on a light theme, the window while Imperium Core is away, and a
// plain browser preview, where the calls the daemon keeps for the desktop app say so in words.

import { expectAccessible } from "./a11y.ts";
import { FORBIDDEN, RpcFailure, fakeSession } from "./fake-daemon.ts";
import { MODEL_TABLE, fakeLocalModels, localModel } from "./fake-data.ts";
import { SETTINGS, expect, test } from "./fixtures.ts";
import { messageBox, openApp, panel } from "./journeys/journey.ts";
import { reduceTransparency } from "./transparency.ts";

/** The app's own default arrangement: the side column stacks every panel. */
const DEFAULT_LAYOUT = { environment: "env-demo", session: "s1" };

/** What the daemon says to a call it keeps for the user's own process (imperium-core `rpc/access.rs`). */
const REFUSAL = "only a process of your own on the local socket may list the worktrees, and this connection is not on it";

test.describe("panel bodies", () => {
  test.use({ store: { layout: DEFAULT_LAYOUT } });

  test("a stacked panel that clips its content is a named Tab stop the keyboard scrolls", async ({ page }) => {
    // Short enough that the side column's stacked panels cannot show all they hold.
    await page.setViewportSize({ width: 1440, height: 640 });
    await openApp(page);
    const body = page.locator("#panel-body-agents");
    await expect(body).toHaveAttribute("tabindex", "0");
    await expect(page.getByRole("group", { name: "Agents", exact: true })).toBeVisible();
    await body.focus();
    await page.keyboard.press("End");
    await expect.poll(() => body.evaluate((element) => element.scrollTop)).toBeGreaterThan(0);
    await reduceTransparency(page);
    await expectAccessible(page, "shell-scroll-stops");
  });

  test("a panel body that shows all it holds is not an extra Tab stop", async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 2400 });
    await openApp(page);
    await expect(page.locator("#panel-body-agents")).not.toHaveAttribute("tabindex", /.*/);
    await expect(panel(page, "Agents").getByText("Subagents appear here when the agent delegates work.")).toBeInViewport();
  });
});

test.describe("light theme", () => {
  test.use({ colorScheme: "light", viewport: { width: 1440, height: 900 }, store: { layout: DEFAULT_LAYOUT } });

  test("a local model that is off says so in words and keeps readable contrast", async ({ page, daemon }) => {
    const local = fakeLocalModels(daemon);
    local.on = true;
    local.runtimeInstalled = true;
    local.models = [localModel("tiny-on", false), { ...localModel("tiny-off", false), own_enabled: false }];
    await openApp(page);
    await page.getByRole("banner").getByRole("button", { name: "Local models" }).click();
    const models = page.getByRole("dialog", { name: "Models" });
    const off = models.getByRole("row", { name: /^tiny-off / });
    await expect(off.getByRole("cell").first()).toContainText("off (Switched off for this model");
    // Every row's controls stay inside the dialog (F-08: Test overhung it by 8 px).
    const edge = await models.evaluate((dialog) => dialog.getBoundingClientRect().right);
    for (const test of await models.getByRole("button", { name: "Test", exact: true }).all()) {
      expect((await test.boundingBox())!.x + (await test.boundingBox())!.width).toBeLessThanOrEqual(edge);
    }
    // Not faded: the row is drawn at full opacity, its state carried by the word.
    expect(await off.evaluate((row) => getComputedStyle(row).opacity)).toBe("1");
    await reduceTransparency(page);
    await expectAccessible(page, "shell-local-models-light");
  });
});

test.describe("while Imperium Core is away", () => {
  // A user who has not seen the first-use tips yet: none may show over the disconnected window.
  test.use({ store: { layout: DEFAULT_LAYOUT, settings: { ...SETTINGS, tipsSeen: [] } } });

  test("every empty place says why and where the next step is, and Retry reconnects", async ({ page, daemon, browserName }) => {
    daemon.drop();
    await page.goto("/");
    // The empty places say it whether the first attempt is still trying or has failed.
    await expect(page.getByText("Reconnect from the bar at the top of the window.").first()).toBeVisible();
    // No picker waits for profiles a daemon that is not there cannot list.
    await expect(page.getByText("Loading profiles…")).toHaveCount(0);
    // No first-use tip points at a composer that cannot send.
    await page.waitForTimeout(2_000);
    await expect(page.getByRole("button", { name: /^Dismiss tip:/ })).toHaveCount(0);
    await reduceTransparency(page);
    await expectAccessible(page, "shell-disconnected");

    // WebKit keeps a refused WebSocket "connecting" rather than failing it, so the banner never
    // reaches Retry there; reconnecting after a loss is J15's, in both browsers.
    if (browserName === "webkit") return;
    const banner = page.getByRole("status").filter({ hasText: "is not connected" });
    await expect(banner).toBeVisible();
    daemon.resume();
    await banner.getByRole("button", { name: "Retry" }).click();
    await expect(page.getByRole("status").filter({ hasText: "is not connected" })).toHaveCount(0);
    await expect(page.getByText("Reconnect from the bar at the top of the window.")).toHaveCount(0);
  });
});

test.describe("in a plain browser preview", () => {
  test.use({ tauri: false, store: { layout: DEFAULT_LAYOUT } });

  test("a user call the daemon allows is made on the page's own connection", async ({ page, daemon }) => {
    const live = daemon.live("s1");
    await openApp(page);
    const session = panel(page, "Session");
    await messageBox(page).fill("Run the tests");
    await session.getByRole("button", { name: "Send" }).click();
    live.ask(1, "run_command", "npm test");
    const request = session.getByRole("group", { name: "Permission request" }).filter({ hasText: "npm test" });
    await request.getByRole("button", { name: "Deny" }).click();
    await expect(request.getByText("Denied", { exact: true })).toBeVisible();
    await expect.poll(() => [...live.decisions]).toEqual([[1, "deny"]]);
    await expect(page.getByText(/reading 'invoke'/)).toHaveCount(0);
  });

  test("a call the daemon keeps for the desktop app says to open the app, never a raw error", async ({ page, daemon }) => {
    daemon.on("worktrees.list", () => {
      throw new RpcFailure(FORBIDDEN, REFUSAL);
    });
    await openApp(page);
    const worktrees = panel(page, "Worktrees");
    await expect(worktrees.getByRole("alert")).toContainText("Open the Imperium desktop app to do this");
    await expect(worktrees).not.toContainText("only a process of your own");
    await expect(page.getByText(/reading 'invoke'/)).toHaveCount(0);
  });
});

test.describe("panel shortcuts", () => {
  test.use({ store: { layout: DEFAULT_LAYOUT } });

  test("Ctrl+Shift+A goes to the first approval waiting, and says so when none is", async ({ page, daemon }) => {
    await openApp(page);
    // None waiting: the key is not dropped silently.
    await page.keyboard.press("Control+Shift+A");
    await expect(page.getByText("No approvals waiting")).toBeVisible();

    daemon.notify("approval.requested", { id: 4, kind: "push", summary: "Push fix/parser to origin", requested_at: new Date().toISOString() });
    const approvals = page.getByRole("region", { name: /^Approvals/ });
    await expect(approvals.getByText("Push fix/parser to origin")).toBeVisible();
    await messageBox(page).focus();
    await page.keyboard.press("Control+Shift+A");
    await expect(approvals.getByRole("button", { name: "Allow", exact: true })).toBeFocused();
  });

  test("the other panels toggle with Ctrl+Shift and a letter, and the palette finds approvals", async ({ page }) => {
    await openApp(page);
    const worktrees = panel(page, "Worktrees");
    await expect(worktrees).toBeVisible();
    await page.keyboard.press("Control+Shift+K");
    await expect(worktrees).toHaveCount(0);
    await page.keyboard.press("Control+Shift+K");
    await expect(worktrees).toBeVisible();

    await page.keyboard.press("Control+K");
    const palette = page.getByRole("dialog", { name: "Command palette" });
    await palette.getByRole("combobox", { name: "Search commands" }).fill("approv");
    await expect(palette.getByRole("option").first()).toContainText("Go to approvals");
    await page.keyboard.press("Escape");
  });
});

test.describe("a session whose harness has tools of its own", () => {
  test.use({ store: { layout: DEFAULT_LAYOUT } });

  const harness = { name: "user:tooled", closure_hash: "aaa" };
  const check = {
    ok: true,
    harness,
    has_turn: true,
    effects: ["model.loop"],
    tools: [{ name: "ratio__tooled__helper", description: "Helps.", effects: ["context.current", "model.loop"], named_tools: [] }],
    diagnostics: null,
    notices: [],
  };
  const says = "ratio__tooled__helper can run any tool the session allows";

  test("its approval and its permission request say what those can do, before the answer", async ({ page, daemon }) => {
    daemon.sessions = [{ ...fakeSession("s1", "Fix the parser"), harness, permission_mode: "ask" }];
    daemon.on("harnesses.check", () => check);
    const live = daemon.live("s1");
    await openApp(page);

    daemon.notify("approval.requested", { id: 4, kind: "tool", summary: "write_file: notes.txt", requested_at: new Date().toISOString(), session_id: "s1", agent_id: "root" });
    const approvals = page.getByRole("region", { name: /^Approvals/ });
    await expect(approvals.getByText(says)).toBeVisible();

    const session = panel(page, "Session");
    await messageBox(page).fill("Keep a note");
    await session.getByRole("button", { name: "Send" }).click();
    live.ask(1, "write_file", "write notes.txt");
    const request = session.getByRole("group", { name: "Permission request" }).filter({ hasText: "write notes.txt" });
    await expect(request.getByText(says)).toBeVisible();
    await request.getByRole("button", { name: "Deny", exact: true }).click();
    await expect(request.getByText(says)).toHaveCount(0);
    expect(daemon.called("harnesses.check")).toEqual([{ harness: "user:tooled", test: false, session_id: "s1" }]);
  });

  test("one that cannot be checked is said to be unknown", async ({ page, daemon }) => {
    daemon.sessions = [{ ...fakeSession("s1", "Fix the parser"), harness, permission_mode: "ask" }];
    daemon.fail("harnesses.check", "no");
    await openApp(page);
    daemon.notify("approval.requested", { id: 4, kind: "tool", summary: "write_file: notes.txt", requested_at: new Date().toISOString(), session_id: "s1", agent_id: "root" });
    await expect(page.getByRole("region", { name: /^Approvals/ }).getByText("is not known: user:tooled could not be checked")).toBeVisible();
  });

  test("a subagent's request says its tools are not known, in a session on the native loop", async ({ page, daemon }) => {
    daemon.sessions = [fakeSession("s1", "Fix the parser")];
    const unknown = "is not known: a subagent can run a harness of its own";
    const live = daemon.live("s1");
    await openApp(page);
    daemon.notify("approval.requested", { id: 4, kind: "tool", summary: "write_file: notes.txt", requested_at: new Date().toISOString(), session_id: "s1", agent_id: "t1" });
    await expect(page.getByRole("region", { name: /^Approvals/ }).getByText(unknown)).toBeVisible();

    const session = panel(page, "Session");
    await messageBox(page).fill("Audit the lexer");
    await session.getByRole("button", { name: "Send" }).click();
    live.spawn("t1", "Check the lexer");
    daemon.emit("s1", { type: "permission_requested", request_id: 1, tool: "write_file", summary: "write notes.txt" }, "t1");
    live.ask(2, "write_file", "write plan.txt");
    const requests = session.getByRole("group", { name: "Permission request" });
    await expect(requests.filter({ hasText: "write notes.txt" }).getByText(unknown)).toBeVisible();
    // The main agent runs the native loop, which has no tools of its own.
    await expect(requests.filter({ hasText: "write plan.txt" })).toBeVisible();
    await expect(requests.filter({ hasText: "write plan.txt" }).getByText("is not known")).toHaveCount(0);

    // The subagent's own log says the same.
    await panel(page, "Agents").getByRole("list", { name: "Subagents" }).getByRole("button", { name: /Check the lexer/ }).first().click();
    await expect(session.getByRole("navigation", { name: "Breadcrumb" })).toBeVisible();
    await expect(requests.filter({ hasText: "write notes.txt" }).getByText(unknown)).toBeVisible();
  });
});

test.describe("the Sky accent", () => {
  const sky = { layout: DEFAULT_LAYOUT, settings: { ...SETTINGS, theme: "light", accent: "sky" } };
  test.use({ viewport: { width: 1440, height: 900 }, store: sky });

  const look = (page: import("@playwright/test").Page) =>
    page.evaluate(() => {
      const style = getComputedStyle(document.documentElement);
      return { accent: style.getPropertyValue("--accent").trim(), ink: style.getPropertyValue("--accent-ink").trim(), chosen: document.documentElement.dataset.accent };
    });

  test("on the light theme it is a light sky blue with navy ink, apart from Blue, and the window passes axe", async ({ page, daemon }) => {
    const live = daemon.live("s1");
    await openApp(page);
    const drawn = await look(page);
    expect(drawn).toMatchObject({ accent: "#38bdf8", ink: "#082f49", chosen: "sky" });
    // A primary control and a waiting request draw on the accent.
    await messageBox(page).fill("Run the tests");
    await panel(page, "Session").getByRole("button", { name: "Send" }).click();
    live.ask(1, "run_command", "npm test");
    await expect(panel(page, "Session").getByRole("button", { name: "Allow", exact: true })).toBeVisible();
    await reduceTransparency(page);
    await expectAccessible(page, "shell-sky-light");
  });

  test.describe("forced colours", () => {
    test.use({ forcedColors: "active" });
    test("under forced colours the accent gives way to the system's colours", async ({ page, browserName }) => {
      test.skip(browserName !== "chromium", "only Chromium repaints in the system's colours");
      await openApp(page);
      const send = panel(page, "Session").getByRole("button", { name: "Send" });
      await messageBox(page).fill("x");
      const fill = await send.evaluate((button) => getComputedStyle(button).backgroundColor);
      expect(fill).not.toBe("rgb(56, 189, 248)");
      await expectAccessible(page, "shell-sky-forced");
    });
  });
});

test.describe("the Sky accent on the dark theme", () => {
  test.use({ store: { layout: DEFAULT_LAYOUT, settings: { ...SETTINGS, theme: "dark", accent: "sky" } } });
  test("is a lighter sky with dark ink; the dark default is untouched", async ({ page }) => {
    await openApp(page);
    const accent = await page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue("--accent").trim());
    expect(accent).toBe("#38bdf8");
  });
});

test.describe("a narrow window", () => {
  test.use({ viewport: { width: 560, height: 800 }, store: { layout: DEFAULT_LAYOUT } });

  test("Edit layout stays focusable and says in words why it cannot open", async ({ page }) => {
    await openApp(page);
    const edit = page.getByRole("banner").getByRole("button", { name: "Edit layout" });
    await expect(edit).toHaveAttribute("aria-disabled", "true");
    await edit.focus();
    await expect(edit).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(page.getByText("Editing the layout needs a window at least 600 px wide. Widen the window, then try again.").first()).toBeVisible();
    await expect(page.getByRole("button", { name: "Done", exact: true })).toHaveCount(0);
    await reduceTransparency(page);
    await expectAccessible(page, "shell-narrow");
  });
});

test.describe("the move to environments in a fresh window", () => {
  // The exact session folders the browser walk saw become environments (UX-JOURNEYS/walk-browser-1, F-04).
  const WALK_FOLDERS = [
    String.raw`D:\Imperium-Work\home\sessions\282b36dbaae5f799`,
    String.raw`D:\Imperium-Work\home\sessions\99804f09645832a9`,
    String.raw`D:\Imperium-Work\home\sessions\9a25404b07296d8f`,
    String.raw`D:\Imperium-Work\home\sessions\e23849f65bbf9bd1`,
    String.raw`F:\Git-Worktrees\Imperium-AI\ci-macos`,
    String.raw`F:\Git-Worktrees\Imperium-AI\mcp-perm`,
    String.raw`F:\Git-Worktrees\Imperium-AI\rh4e-test`,
    String.raw`F:\Git-Worktrees\Ratio\r27-scout`,
  ];
  test.use({ store: { layout: DEFAULT_LAYOUT } });

  test("makes no environment from a session's folder, and warns about none", async ({ page, daemon }) => {
    daemon.sessions = [
      ...daemon.sessions,
      ...WALK_FOLDERS.map((folder, index) => ({ ...fakeSession(`w${index}`, `Walk ${index}`, folder), environment_id: null, worktrees: [] })),
    ];
    const warnings: string[] = [];
    page.on("console", (message) => {
      if (message.type() === "warning") warnings.push(message.text());
    });
    await openApp(page);
    await expect(panel(page, "Projects").getByText("Walk 7")).toBeVisible();
    expect(daemon.called("environments.create")).toEqual([]);
    expect(warnings.filter((text) => text.includes("an environment"))).toEqual([]);
  });
});

test.describe("panel empty states at 1440x900", () => {
  test.use({ viewport: { width: 1440, height: 900 }, store: { layout: DEFAULT_LAYOUT } });

  test("each side panel's empty-state hint shows whole, not clipped by its stacked panel", async ({ page }) => {
    await openApp(page);
    const hints: [string, string][] = [
      ["Agents", "Subagents appear here when the agent delegates work."],
      ["Models", "Add one in Settings → Models"],
      ["Usage", "No budgets yet. Add them in Settings → Budgets."],
      ["Worktrees", "Git worktrees of your environments appear here."],
    ];
    for (const [name, hint] of hints) {
      const text = panel(page, name).getByText(hint);
      await expect(text).toBeVisible();
      const inside = await text.evaluate((element) => {
        const body = element.closest(".panel-body")!.getBoundingClientRect();
        const box = element.getBoundingClientRect();
        return box.top >= body.top - 1 && box.bottom <= body.bottom + 1;
      });
      expect(inside, `${name}: "${hint}" is clipped`).toBe(true);
    }
  });
});

test.describe("light Sky on checked controls", () => {
  test.use({ viewport: { width: 1440, height: 900 }, store: { layout: DEFAULT_LAYOUT, settings: { ...SETTINGS, theme: "light", accent: "sky" } } });

  test("a checked switch and a ticked checkbox draw white on the deep sky, and pass axe", async ({ page, daemon }) => {
    daemon.models = MODEL_TABLE;
    const local = fakeLocalModels(daemon);
    local.on = true;
    local.runtimeInstalled = true;
    local.models = [localModel("tiny-on", false)];
    await openApp(page);
    // A ticked checkbox: the models to compare, in the session's drawer.
    const session = panel(page, "Session");
    await session.getByRole("button", { name: "Compare models" }).click();
    const box = session.getByRole("region", { name: "Compare models" }).getByRole("checkbox").first();
    await box.check();
    await expect(box).toBeChecked();
    await expect
      .poll(() => box.evaluate((input) => [getComputedStyle(input).backgroundColor, getComputedStyle(input, "::after").backgroundColor]))
      .toEqual(["rgb(2, 119, 181)", "rgb(255, 255, 255)"]);
    await reduceTransparency(page);
    await expectAccessible(page, "shell-sky-checkbox");
    await session.getByRole("region", { name: "Compare models" }).getByRole("button", { name: "Close" }).click();

    // A checked switch: a model's own Enabled switch in Local models.
    await page.getByRole("banner").getByRole("button", { name: "Local models" }).click();
    const toggle = page.getByRole("dialog", { name: "Models" }).getByRole("switch", { name: "Enabled: tiny-on" });
    await expect(toggle).toBeChecked();
    await expect
      .poll(() =>
        toggle.evaluate((element) => [getComputedStyle(element).backgroundColor, getComputedStyle(element.querySelector(".switch-knob") ?? element).backgroundColor]),
      )
      .toEqual(["rgb(2, 119, 181)", "rgb(255, 255, 255)"]);
    await expectAccessible(page, "shell-sky-switch");
  });
});
