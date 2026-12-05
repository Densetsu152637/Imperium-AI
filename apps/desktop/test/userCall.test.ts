// The user-only daemon calls (daemon/userCall.ts): inside the app they go through the native
// `runtime_user_call` command with the method, the params and the daemon the window is attached
// to; outside it they are ordinary calls.

import assert from "node:assert/strict";
import { test } from "node:test";

import { callAsUser, turnCallerFor, withAttachedDaemon } from "../src/daemon/userCall.ts";

test("inside the app a settings call goes through the native command, not the daemon connection", async () => {
  const sent: Array<[string, Record<string, unknown>]> = [];
  const direct: string[] = [];
  const result = await callAsUser<{ ok: boolean }>(
    {
      call: async (method) => {
        direct.push(method);
        return { ok: false } as never;
      },
    },
    "config.set",
    { key: "runtime.llamacpp.custom_path", value: "/opt/llama-server" },
    {
      inside: true,
      invoke: async (command, args) => {
        sent.push([command, args]);
        return { ok: true };
      },
    },
    "launch-token",
  );
  assert.deepEqual(sent, [["runtime_user_call", { method: "config.set", params: { key: "runtime.llamacpp.custom_path", value: "/opt/llama-server" }, daemon: "launch-token" }]]);
  assert.deepEqual(direct, []);
  assert.equal(result.ok, true);
});

test("outside the app it is an ordinary daemon call", async () => {
  const direct: Array<[string, unknown]> = [];
  const result = await callAsUser<{ ok: boolean }>(
    {
      call: async (method, params) => {
        direct.push([method, params]);
        return { ok: true } as never;
      },
    },
    "runtime.set_server",
    { path: "/opt/llama-server" },
    {
      inside: false,
      invoke: async () => {
        throw new Error("no native command outside the app");
      },
    },
  );
  assert.deepEqual(direct, [["runtime.set_server", { path: "/opt/llama-server" }]]);
  assert.equal(result.ok, true);
});

test("a refusal from the daemon reaches the caller as an error", async () => {
  await assert.rejects(
    callAsUser(
      { call: async () => ({}) as never },
      "config.set",
      { key: "mcp.trusted_projects", value: null },
      {
        inside: true,
        invoke: async () => {
          throw "only a process of your own on the local socket may make the change";
        },
      },
      "launch-token",
    ),
  );
});

test("inside the app a window that is not attached to a daemon sends nothing", async () => {
  let sent = 0;
  await assert.rejects(
    callAsUser(
      { call: async () => ({}) as never },
      "approvals.respond",
      { id: 1, approve: true },
      {
        inside: true,
        invoke: async () => {
          sent += 1;
          return {};
        },
      },
      null,
    ),
    /not connected/,
  );
  assert.equal(sent, 0);
});

test("the user's own message in a project agent's session goes on the app's own connection and succeeds", async () => {
  // A project agent's own session: not persistent, not started by an agent, in no environment
  // with rules of its own. Only the daemon's `reaches_further` says it reaches further.
  const projectAgent = {
    session_id: "s-agent",
    persistent: false,
    environment_id: null,
    reaches_further: true,
  };
  const plain = { ...projectAgent, session_id: "s-plain", reaches_further: false };
  const own: string[] = [];
  const webview: string[] = [];
  const ownCaller = {
    call: async <Result,>(method: string) => {
      own.push(method);
      return { queued: false } as Result;
    },
  };
  // The webview's connection is a token holder the daemon refuses here, as it would (-32005).
  const webviewCaller = {
    call: async <Result,>(method: string): Promise<Result> => {
      webview.push(method);
      throw Object.assign(new Error("only a process of your own may send a message to this session"), { code: -32005 });
    },
  };
  const sent = await turnCallerFor(projectAgent, ownCaller, webviewCaller).call<{ queued: boolean }>("session.send", {
    session_id: "s-agent",
    text: "hello",
  });
  assert.equal(sent.queued, false);
  assert.deepEqual(own, ["session.send"]);
  assert.deepEqual(webview, []);
  // A plain session stays on the webview's connection; no summary yet, too.
  assert.equal(turnCallerFor(plain, ownCaller, webviewCaller), webviewCaller);
  assert.equal(turnCallerFor(undefined, ownCaller, webviewCaller), webviewCaller);
});

test("the app's other own commands name the daemon the window is attached to, or none", async () => {
  const sent: Array<[string, Record<string, unknown>]> = [];
  const native = async (command: string, args: Record<string, unknown>) => {
    sent.push([command, args]);
    return { erased: true };
  };
  await withAttachedDaemon(native, () => "launch-token")("session_erase", { session: "s1" });
  // With no daemon attached the command gets an empty token, which the app refuses.
  await withAttachedDaemon(native, () => null)("browser_control", { session: "s1", user: true });
  assert.deepEqual(sent, [
    ["session_erase", { session: "s1", daemon: "launch-token" }],
    ["browser_control", { session: "s1", user: true, daemon: "" }],
  ]);
});
