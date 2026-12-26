// A native-command stand-in exercises the actual desktop renderer without real servers or credentials.
import type { HandshakeResult } from "@imperium/protocol";
import type { Page } from "@playwright/test";
import { expect, test } from "./fixtures.ts";
import { openApp, panel } from "./journeys/journey.ts";

const profile = {
  name: "example",
  target: { kind: "tls", url: "wss://example.test/rpc", pin: "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=" },
};

async function openServers(page: Page) {
  await page.getByRole("banner").getByRole("button", { name: "Settings", exact: true }).click();
  const settings = page.getByRole("dialog", { name: "Settings" });
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Servers", exact: true }).click();
  return settings;
}

test("an authenticated server hides permanent deletion while archive and the local switch remain available", async ({ page, native, daemon }) => {
  const handshake = await daemon.dispatch("system.handshake", {});
  if ("error" in handshake) throw new Error("The fixture did not supply a handshake.");
  native
    .on("remote_profiles", () => ({ ssh: false, profiles: [profile] }))
    .on("remote_open", () => ({ ...(handshake.result as HandshakeResult), server: true }))
    .on("remote_call", async ({ method, params }) => {
      const answer = await daemon.dispatch(String(method), params);
      if ("error" in answer) throw new Error(answer.error.message);
      return answer.result;
    })
    .on("remote_close", () => null);

  await openApp(page);
  const settings = await openServers(page);
  await settings.getByRole("button", { name: "Connect to example" }).click();
  const badge = page.getByRole("banner").getByText("Server", { exact: true });
  await expect(badge).toBeVisible();
  expect(await page.evaluate(() => localStorage.getItem("imperium.desktopServer"))).toBe("example");
  const opened = native.calls.find(({ command }) => command === "remote_open");
  expect(opened?.args.name).toBe("example");
  expect(opened?.args.handle).toEqual(expect.any(String));
  expect(opened?.args).not.toHaveProperty("token");
  await expect(settings.getByRole("textbox", { name: /token|credential/i })).toHaveCount(0);

  await settings.getByRole("button", { name: "Close settings" }).click();
  const sessionMenu = panel(page, "Projects").getByRole("button", { name: "More for Fix the parser" });
  await sessionMenu.click();
  await expect(page.getByRole("menuitem", { name: "Delete…" })).toHaveCount(0);
  await expect(page.getByRole("menuitem", { name: "Archive", exact: true })).toBeVisible();
  await page.keyboard.press("Escape");

  const returning = await openServers(page);
  await returning.getByRole("button", { name: "Use local daemon" }).click();
  await expect(badge).toHaveCount(0);
  await returning.getByRole("button", { name: "Close settings" }).click();
  await sessionMenu.click();
  await expect(page.getByRole("menuitem", { name: "Delete…" })).toBeVisible();
  expect(native.calls.filter(({ command }) => command === "remote_close").map(({ args }) => args.handle)).toContain(opened?.args.handle);
});

test("native pin refusal never publishes a server client or starts a relay call", async ({ page, native }) => {
  native
    .on("remote_profiles", () => ({ ssh: false, profiles: [profile] }))
    .on("remote_open", () => { throw new Error("The server key does not match the saved pin."); })
    .on("remote_call", () => { throw new Error("The relay unexpectedly sent a call."); })
    .on("remote_close", () => null);
  await openApp(page);
  const settings = await openServers(page);
  await settings.getByRole("button", { name: "Connect to example" }).click();
  await expect(settings.getByText(/does not match the saved pin/)).toBeVisible();
  await expect(page.getByRole("banner").getByText("Server", { exact: true })).toHaveCount(0);
  expect(native.calls.some(({ command }) => command === "remote_call")).toBe(false);
});
