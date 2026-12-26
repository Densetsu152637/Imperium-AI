// A native-command stand-in exercises the actual desktop renderer without real servers or credentials.
import type { AgentEvent, HandshakeResult, SessionMergeResult, SessionMoveResult } from "@imperium/protocol";
import type { Page } from "@playwright/test";
import { expect, test, type NativeCommands } from "./fixtures.ts";
import { fakeEnvironment, fakeSession, type FakeDaemon } from "./fake-daemon.ts";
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

test("an authenticated server hides session Delete and both Move actions until the local daemon is selected", async ({ page, native, daemon }) => {
  daemon.environments = [fakeEnvironment("env-demo", "demo", "/work/demo"), fakeEnvironment("env-tools", "tools", "/work/tools")];
  await pretendServer(native, daemon);
  native.on("remote_profiles", () => ({ ssh: false, profiles: [profile] }));

  await openApp(page);
  const settings = await openServers(page);
  await settings.getByRole("button", { name: "Connect to example" }).click();
  const badge = page.getByRole("banner").getByText("Server", { exact: true });
  await expect(badge).toBeVisible();
  expect(await page.evaluate(() => localStorage.getItem("imperium.desktopServer"))).toBe("example");
  const opened = native.calls.find(({ command, args }) => command === "remote_open" && args.name === "example");
  expect(opened?.args.name).toBe("example");
  expect(opened?.args.handle).toEqual(expect.any(String));
  expect(opened?.args).not.toHaveProperty("token");
  await expect(settings.getByRole("textbox", { name: /token|credential/i })).toHaveCount(0);

  await settings.getByRole("button", { name: "Close settings" }).click();
  const projects = panel(page, "Projects");
  const sessionRow = projects.getByRole("list", { name: "Sessions in demo" }).getByRole("button", { name: /Fix the parser/ }).first();
  const sessionMenu = projects.getByRole("button", { name: "More for Fix the parser" });
  const toolsMenu = projects.getByRole("button", { name: "More for tools", exact: true });
  await sessionRow.click();
  await sessionMenu.click();
  await expect(page.getByRole("menuitem", { name: "Delete…" })).toHaveCount(0);
  await expect(page.getByRole("menuitem", { name: "Move to project…" })).toHaveCount(0);
  await expect(page.getByRole("menuitem", { name: "Archive", exact: true })).toBeVisible();
  await page.keyboard.press("Escape");
  await toolsMenu.click();
  await expect(page.getByRole("menuitem", { name: "Edit", exact: true })).toBeVisible();
  await expect(page.getByRole("menuitem", { name: "Move the open session here…" })).toHaveCount(0);
  await page.keyboard.press("Escape");

  const returning = await openServers(page);
  await returning.getByRole("button", { name: "Use local daemon" }).click();
  await expect(badge).toHaveCount(0);
  await returning.getByRole("button", { name: "Close settings" }).click();
  await sessionRow.click();
  await sessionMenu.click();
  await expect(page.getByRole("menuitem", { name: "Delete…" })).toBeVisible();
  await expect(page.getByRole("menuitem", { name: "Move to project…" })).toBeEnabled();
  await page.keyboard.press("Escape");
  await toolsMenu.click();
  await expect(page.getByRole("menuitem", { name: "Move the open session here…" })).toBeEnabled();
  expect(native.calls.filter(({ command }) => command === "remote_close").map(({ args }) => args.handle)).toContain(opened?.args.handle);
});

test("native pin refusal never publishes a server client or starts a relay call", async ({ page, native }) => {
  native
    .on("remote_profiles", () => ({ ssh: false, profiles: [profile] }))
    .on("remote_open", ({ name }) => { if (name) throw new Error("The server key does not match the saved pin."); return null; })
    .on("remote_call", () => { throw new Error("The relay unexpectedly sent a call."); })
    .on("remote_close", () => null);
  await openApp(page);
  const settings = await openServers(page);
  await settings.getByRole("button", { name: "Connect to example" }).click();
  await expect(settings.getByText(/does not match the saved pin/)).toBeVisible();
  await expect(page.getByRole("banner").getByText("Server", { exact: true })).toHaveCount(0);
  expect(native.calls.some(({ command }) => command === "remote_call")).toBe(false);
});


async function pretendServer(native: NativeCommands, daemon: FakeDaemon) {
  const handshake = await daemon.dispatch("system.handshake", {});
  if ("error" in handshake) throw new Error("The fixture did not supply a handshake.");
  native
    .on("remote_open", ({ name }) => name ? { ...(handshake.result as HandshakeResult), server: true } : null)
    .on("remote_call", async ({ method, params }) => {
      const answer = await daemon.dispatch(String(method), params);
      if ("error" in answer) throw new Error(answer.error.message);
      return answer.result;
    })
    .on("remote_close", () => null);
}

async function switchFromAnotherWindow(page: Page) {
  await page.evaluate(() => {
    const key = "imperium.desktopServer";
    localStorage.setItem(key, "example");
    window.dispatchEvent(new StorageEvent("storage", { key, newValue: "example" }));
  });
  await expect(page.getByRole("banner").getByText("Server", { exact: true })).toBeVisible();
}

// Allow the renderer to process the resolved native bridge call and paint its result.
const flushFrame = (page: Page) => page.evaluate(() => new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(() => done()))));

function delayed<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((finish) => { resolve = finish; });
  return { promise, resolve };
}

test("server Allow, Deny and questions use the relay and wait for acknowledgement", async ({ page, daemon, native }) => {
  await pretendServer(native, daemon);
  const history: AgentEvent[] = [
    { agent_id: "root", event: { type: "permission_requested", request_id: 7, tool: "write_file", summary: "write allow.txt" } },
    { agent_id: "root", event: { type: "permission_requested", request_id: 8, tool: "write_file", summary: "write deny.txt" } },
    { agent_id: "root", event: {
      type: "questions_asked",
      request_id: 9,
      questions: [{ question: "Which branch?", options: [], recommended: "main" }],
    } },
  ];
  daemon.on("session.subscribe", () => ({ history }));
  const permission = delayed<Record<string, never>>();
  const questions = delayed<Record<string, never>>();
  let firstAttempt = true;
  daemon.on("session.respond", (params) => {
    if ((params as { request_id: number }).request_id === 8) return {};
    if (firstAttempt) {
      firstAttempt = false;
      return null;
    }
    return permission.promise;
  });
  daemon.on("session.answer", () => questions.promise);

  await openApp(page);
  await switchFromAnotherWindow(page);
  await panel(page, "Projects").getByRole("list", { name: "Sessions in demo" }).getByRole("button", { name: /Fix the parser/ }).first().click();
  const session = panel(page, "Session");
  const allow = session.getByRole("group", { name: "Permission request" }).filter({ hasText: "write allow.txt" });
  const deny = session.getByRole("group", { name: "Permission request" }).filter({ hasText: "write deny.txt" });
  await allow.getByRole("button", { name: "Allow", exact: true }).click();
  await expect(page.getByText("Imperium Core did not acknowledge the answer.", { exact: true }).first()).toBeVisible();
  await expect(allow.getByRole("button", { name: "Allow", exact: true })).toBeVisible();
  await allow.getByRole("button", { name: "Allow", exact: true }).click();
  await expect.poll(() => daemon.called("session.respond").length).toBe(2);
  await expect(allow.getByRole("button", { name: "Allow", exact: true })).toBeVisible();
  permission.resolve({});
  await expect(allow.getByText("Allowed", { exact: true })).toBeVisible();

  await deny.getByRole("button", { name: "Deny", exact: true }).click();
  await expect(deny.getByText("Denied", { exact: true })).toBeVisible();
  const form = session.getByRole("form", { name: "Questions from the agent" });
  await form.getByRole("textbox", { name: "Which branch?" }).fill("release");
  await form.getByRole("button", { name: "Send answers" }).click();
  await expect.poll(() => daemon.called("session.answer").length).toBe(1);
  await expect(form.getByRole("button", { name: "Send answers" })).toBeVisible();
  questions.resolve({});
  await expect(form.getByText("Answered", { exact: true })).toBeVisible();

  expect(native.calls.filter(({ command, args }) => command === "remote_call" && args.method === "session.respond").map(({ args }) => args.params)).toEqual([
    { session_id: "s1", request_id: 7, decision: "allow" },
    { session_id: "s1", request_id: 7, decision: "allow" },
    { session_id: "s1", request_id: 8, decision: "deny" },
  ]);
  expect(native.calls.filter(({ command, args }) => command === "remote_call" && args.method === "session.answer").map(({ args }) => args.params)).toEqual([
    { session_id: "s1", request_id: 9, answers: ["release"] },
  ]);
});

test("a widened server branch previews and merges over its relay despite a late local reply for the same branch", async ({ page, daemon, native }) => {
  const localBranch = {
    ...fakeSession("s1", "Local branch"),
    reaches_further: true,
    branched_from: { session_id: "s0", at: 0 },
    worktrees: [{
      path: "/work/demo-branch", repo: "/work/demo", ahead: 1, behind: 0,
      dirty: false, main: false, bytes: 1, bytes_capped: false, owner: { kind: "session" as const, session_id: "s1" },
    }],
  };
  const source = fakeSession("s0", "Source");
  daemon.sessions = [localBranch, source];
  const localPreview = delayed<SessionMergeResult>();
  daemon.on("session.merge", () => localPreview.promise);
  await pretendServer(native, daemon);
  native.on("remote_call", async ({ method, params }) => {
    if (method === "session.list") return { sessions: [{ ...localBranch, title: "Server branch" }, source] };
    if (method === "session.merge") {
      const { dry_run, archive_branch } = params as { dry_run: boolean; archive_branch: boolean };
      return {
        merged: !dry_run, archived: archive_branch,
        repos: [{ repo: "/work/demo", changed: ["server-preview.txt"], conflicts: [], skipped_secrets: [], skipped_submodules: [] }],
      } satisfies SessionMergeResult;
    }
    const reply = await daemon.dispatch(String(method), params);
    if ("error" in reply) throw new Error(reply.error.message);
    return reply.result;
  });

  await openApp(page);
  const merge = page.getByRole("dialog", { name: "Merge branch" });
  await page.getByRole("button", { name: "Merge into source…" }).click();
  await expect.poll(() => daemon.called("session.merge").length).toBe(1);
  await expect(merge.getByText("Working out what would change…")).toBeVisible();

  await switchFromAnotherWindow(page);
  await expect(merge).toHaveCount(0);
  await panel(page, "Projects").getByRole("list", { name: "Sessions in demo" }).getByRole("button", { name: /Server branch/ }).first().click();
  await page.getByRole("button", { name: "Merge into source…" }).click();
  await expect(merge.getByText("Changed: server-preview.txt")).toBeVisible();

  localPreview.resolve({ merged: false, archived: false, repos: [], nothing_to_merge: "stale local preview" });
  await flushFrame(page);
  await expect(merge.getByText("Changed: server-preview.txt")).toBeVisible();
  await expect(merge.getByText("Nothing to merge: stale local preview")).toHaveCount(0);
  await merge.getByRole("checkbox", { name: "Archive the branch after merging" }).check();
  await merge.getByRole("button", { name: "Merge", exact: true }).click();
  await expect(merge.getByText(/Merged 1 file into the source/)).toBeVisible();

  const relayCalls = native.calls.filter(({ command, args }) => command === "remote_call" && args.method === "session.merge");
  expect(relayCalls.map(({ args }) => args.params)).toEqual([
    { session_id: "s1", dry_run: true, archive_branch: false },
    { session_id: "s1", dry_run: false, archive_branch: true },
  ]);
  expect(relayCalls[0]?.args.handle).toBe(relayCalls[1]?.args.handle);
  expect(daemon.called("session.merge")).toEqual([{ session_id: "s1", dry_run: true, archive_branch: false }]);
});

test("a pending move completion cannot move the new server's copy of the session", async ({ page, daemon, native }) => {
  daemon.environments = [fakeEnvironment("env-demo", "demo", "/work/demo"), fakeEnvironment("env-tools", "tools", "/work/tools")];
  const oldMove = delayed<SessionMoveResult>();
  daemon.on("session.move", () => oldMove.promise);
  await pretendServer(native, daemon);
  await openApp(page);
  const projects = panel(page, "Projects");
  await projects.getByRole("button", { name: "More for Fix the parser" }).click();
  await page.getByRole("menuitem", { name: "Move to project…" }).click();
  const move = page.getByRole("dialog", { name: "Move session" });
  await move.getByRole("button", { name: "Move session", exact: true }).click();
  await expect.poll(() => daemon.called("session.move").length).toBe(1);
  await switchFromAnotherWindow(page);
  await expect(move).toHaveCount(0);

  oldMove.resolve({ moved: true, widens: [] });
  await flushFrame(page);
  const demo = projects.getByRole("list", { name: "Sessions in demo" });
  await expect(demo.getByRole("button", { name: /Fix the parser/ }).first()).toBeVisible();
  await expect(projects.getByRole("list", { name: "Sessions in tools" }).getByRole("button", { name: /Fix the parser/ })).toHaveCount(0);
});
