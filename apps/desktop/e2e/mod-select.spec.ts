// A mod switches the shown session only on the user's press inside it, without losing what was
// typed, and the permission buttons of the session it shows ignore an immediate click. Runs as a
// browser preview, where a mod's frame takes its document from `srcdoc`.

import type { ModListResult } from "@imperium/protocol";

import { fakeSession } from "./fake-daemon.ts";
import { expect, LAYOUT, SETTINGS, test } from "./fixtures.ts";
import { messageBox, openApp, panel } from "./journeys/journey.ts";

const SOURCE = `
import { defineMod } from "@imperium/mod-sdk";
export default defineMod({ activate(ctx) {
  const line = document.createElement("p");
  const early = document.createElement("p");
  const button = document.createElement("button");
  button.textContent = "Show the other";
  button.onclick = async () => {
    const first = await ctx.sessions.select("s2");
    await new Promise((done) => setTimeout(done, 700));
    line.textContent = "answers " + first + " " + (await ctx.sessions.select("s1"));
  };
  document.body.append(button, line, early);
  const unasked = async () => {
    if (!(await ctx.sessions.list()).some((s) => s.sessionId === "s2")) return setTimeout(unasked, 50);
    early.textContent = "unasked " + (await ctx.sessions.select("s2"));
  };
  unasked();
} });
`;

const PANEL = "mod:picker:main";

test.use({
  tauri: false,
  store: {
    settings: SETTINGS,
    layout: { ...LAYOUT, arrangement: [LAYOUT.arrangement[0]!, { id: "main", panels: ["session", PANEL] }] },
  },
});

test.beforeEach(({ daemon }) => {
  daemon.sessions = [fakeSession("s1", "Fix the parser"), fakeSession("s2", "Write the docs")];
  daemon.on("mods.list", (): ModListResult => ({
    mods: [
      {
        id: "picker",
        name: "Picker",
        version: "1.0.0",
        permissions: ["sessions:read", "sessions:select"],
        panels: [{ id: "main", title: "Picker", slot: "sidebar.right" }],
        bundled: false,
        source: SOURCE,
        installed_from: null,
        opt_in: false,
      } as ModListResult["mods"][number],
    ],
    problems: [],
  }));
});

test("a mod switches once per press, and the unsent message stays with its session", async ({ page }) => {
  await openApp(page);
  const mod = page.frameLocator('iframe[title="Picker: main"]');
  await expect(mod.getByText("unasked false")).toBeVisible();
  await messageBox(page).fill("half-written");

  await mod.getByRole("button", { name: "Show the other" }).click();
  await expect(mod.getByText("answers true false")).toBeVisible();
  await expect(messageBox(page)).toHaveValue("");

  await panel(page, "Sessions").getByRole("button", { name: /Fix the parser/ }).first().click();
  await expect(messageBox(page)).toHaveValue("half-written");
});

test("Allow ignores a click made just after a mod's switch", async ({ page, daemon }) => {
  await openApp(page);
  const mod = page.frameLocator('iframe[title="Picker: main"]');
  await expect(mod.getByText("unasked false")).toBeVisible();
  daemon.emit("s2", { type: "permission_requested", request_id: 7, tool: "run_command", summary: "cargo publish" });

  const start = Date.now();
  await page.clock.setFixedTime(start);
  await mod.getByRole("button", { name: "Show the other" }).click();
  const allow = panel(page, "Session").getByRole("button", { name: "Allow", exact: true });
  const answered = () => daemon.calls.filter((call) => call.method === "session.respond").length;
  await allow.click();
  await expect(allow).toBeVisible();
  expect(answered()).toBe(0);

  await page.clock.setFixedTime(start + 1000);
  await allow.click();
  await expect.poll(answered).toBe(1);
});
