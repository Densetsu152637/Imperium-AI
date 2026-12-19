// The Ratio profile picker's other states (PROFILE-PICK; J20 in journeys/profiles.ts is the main
// journey): Ratio off, the settings default, a default that cannot run, a refusal on a connection
// that is not the local socket, another rejection, the Settings row for the default, and the
// picker's screenshots in dark and light (test-results/profile-picker/<browser>-<scheme>.png).

import { join } from "node:path";

import type { Page } from "@playwright/test";

import type { ConfigEntry } from "@imperium/protocol";

import { expectAccessible } from "./a11y.ts";
import { INVALID_PARAMS, RpcFailure } from "./fake-daemon.ts";
import { fakeHarnesses } from "./fake-harnesses.ts";
import { expect, test } from "./fixtures.ts";
import { openApp, panel } from "./journeys/journey.ts";

test.use({ viewport: { width: 1440, height: 900 } });

/** Opens the new-session composer; its Profile picker and first-message box. */
async function newSession(page: Page) {
  await openApp(page);
  await panel(page, "Sessions").getByRole("button", { name: "New session" }).click();
  const session = panel(page, "Session");
  await expect(session.getByRole("heading", { name: "New session" })).toBeVisible();
  return { session, picker: session.getByRole("combobox", { name: "Profile", exact: true }) };
}

test("with ratio.enabled off the picker is disabled, names the setting, and no harness is sent", async ({ page, daemon }) => {
  fakeHarnesses(daemon, { enabled: false, select: "emperor" });
  const { session, picker } = await newSession(page);
  await expect(picker).toHaveAttribute("aria-disabled", "true");
  await expect(picker).toHaveAccessibleDescription(/ratio\.enabled/);
  await expect(session.getByRole("note").filter({ hasText: "ratio.enabled" })).toBeVisible();
  await picker.focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("listbox", { name: "Profile" })).toHaveCount(0);
  await session.getByRole("button", { name: "Start session" }).click();
  await expect.poll(() => daemon.called("session.create")).toEqual([{ environment_id: "env-demo" }]);
});

test("the picker starts on the settings default, and picking another leaves the setting alone", async ({ page, daemon }) => {
  fakeHarnesses(daemon, { select: "consul" });
  const { session, picker } = await newSession(page);
  await expect(picker).toHaveText(/Consul/);
  await picker.click();
  await expect(page.getByRole("listbox", { name: "Profile" }).getByRole("option", { name: /^Consul/ })).toContainText("Your default");
  await page.getByRole("listbox", { name: "Profile" }).getByRole("option", { name: /^Native/ }).click();
  await session.getByRole("button", { name: "Start session" }).click();
  await expect.poll(() => daemon.called("session.create")).toEqual([{ environment_id: "env-demo", harness: "native" }]);
  expect(daemon.called("config.set")).toEqual([]);
  // The native loop is no profile: nothing is named under the message box.
  await expect(session.getByText(/ profile$/)).toHaveCount(0);
});

test("a default that cannot run a session starts the picker on native and says so", async ({ page, daemon }) => {
  fakeHarnesses(daemon, { select: "aedile" });
  const { session, picker } = await newSession(page);
  await expect(picker).toHaveText(/Native/);
  await expect(session.getByRole("note").filter({ hasText: "Your default profile, Aedile, cannot run a session" })).toBeVisible();
});

test("refused on a connection that is not the local socket: the session runs native and the refusal is shown", async ({ page, daemon }) => {
  fakeHarnesses(daemon, { select: "emperor", refuseProfiles: true });
  const { session } = await newSession(page);
  await session.getByRole("button", { name: "Start session" }).click();
  const toast = page.getByRole("alert").filter({ hasText: "Emperor was not used" });
  await expect(toast).toContainText("only a process of your own on the local socket may select a session's harness");
  await expect(toast).not.toContainText("-32005");
  expect(daemon.called("session.create")).toEqual([
    { environment_id: "env-demo", harness: "emperor" },
    { environment_id: "env-demo", harness: "native" },
  ]);
  await expect(session.getByText("Emperor profile")).toHaveCount(0);
});

test("any other rejection shows the daemon's error and creates no session", async ({ page, daemon }) => {
  fakeHarnesses(daemon, { select: "emperor" });
  daemon.on("session.create", () => {
    throw new RpcFailure(INVALID_PARAMS, "user:emperor does not compile: main.ratio:3: unknown name");
  });
  const { session } = await newSession(page);
  await session.getByRole("button", { name: "Start session" }).click();
  await expect(session.getByRole("alert").filter({ hasText: "does not compile" })).toBeVisible();
  expect(daemon.called("session.create")).toEqual([{ environment_id: "env-demo", harness: "emperor" }]);
  await expect(session.getByRole("heading", { name: "New session" })).toBeVisible();
});

const entry = (key: string, label: string, kind: ConfigEntry["kind"], value: unknown, fallback: unknown): ConfigEntry => ({
  key,
  section: key.split(".")[0],
  label,
  description: "",
  kind,
  options: [],
  default: fallback,
  value,
  source: value === fallback ? "default" : "user",
  restart: false,
});

test("Settings → Agents edits the default profile and Ratio's switch", async ({ page, daemon }) => {
  fakeHarnesses(daemon);
  daemon.config = [entry("ratio.enabled", "Ratio profiles", "bool", true, true), entry("harness.select", "Default profile", "string", null, null)];
  daemon.on("config.set", (params) => {
    const { key, value } = params as { key: string; value: unknown };
    const changed = daemon.config.find((one) => one.key === key)!;
    return { entry: { ...changed, value, source: value === null ? "default" : "user" }, restart: false, overridden: false };
  });
  await openApp(page);
  await page.getByRole("banner").getByRole("button", { name: "Settings" }).click();
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Agents", exact: true }).click();
  const select = settings.getByRole("combobox", { name: "Default profile" });
  await expect(select).toHaveText(/Native/);
  await select.click();
  const list = page.getByRole("listbox", { name: "Default profile" });
  await expect(list.getByRole("option")).toHaveText([/^Native/, /^Consul/, /^Emperor/]);
  await list.getByRole("option", { name: /^Emperor/ }).click();
  await expect.poll(() => daemon.called("config.set")).toEqual([{ key: "harness.select", value: "emperor" }]);
  await expect(select).toHaveText(/Emperor/);
  await settings.getByRole("switch", { name: "Ratio profiles" }).click();
  await expect.poll(() => daemon.called("config.set").at(-1)).toEqual({ key: "ratio.enabled", value: false });
});

for (const scheme of ["dark", "light"] as const) {
  test(`the open picker is accessible in ${scheme} (screenshot)`, async ({ page, daemon }, testInfo) => {
    await page.emulateMedia({ colorScheme: scheme });
    fakeHarnesses(daemon, { select: "emperor" });
    const { picker } = await newSession(page);
    // As the Appearance setting sets it (matrix.ts does the same).
    await page.evaluate((value) => {
      document.documentElement.dataset.theme = value;
    }, scheme);
    await picker.click();
    await expect(page.getByRole("listbox", { name: "Profile" })).toBeVisible();
    await expectAccessible(page, "profile-picker");
    await page.screenshot({ path: join(testInfo.project.outputDir, "profile-picker", `${testInfo.project.name}-${scheme}.png`) });
  });
}
