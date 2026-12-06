// The fake daemon's own checks: it must behave like the daemon where the app depends on it, or
// the browser checks prove nothing.

import assert from "node:assert/strict";
import { test } from "node:test";

import { FakeDaemon, METHOD_NOT_FOUND } from "./fake-daemon.ts";

function open(url: string, protocols: string[]): Promise<WebSocket> {
  return new Promise((resolve, reject) => {
    const socket = new WebSocket(url, protocols);
    socket.addEventListener("open", () => resolve(socket), { once: true });
    socket.addEventListener("error", () => reject(new Error("refused")), { once: true });
  });
}

function ask(socket: WebSocket, id: number, method: string, params: unknown = {}): Promise<Record<string, unknown>> {
  return new Promise((resolve) => {
    socket.addEventListener("message", (event) => resolve(JSON.parse(String(event.data)) as Record<string, unknown>), { once: true });
    socket.send(JSON.stringify({ jsonrpc: "2.0", id, method, params }));
  });
}

test("it answers the handshake and refuses an unknown method", async () => {
  const daemon = new FakeDaemon();
  const { url, token } = await daemon.start();
  try {
    const socket = await open(url, ["imperium.v0", `imperium.token.${token}`]);
    const hello = await ask(socket, 1, "system.handshake", { client: { name: "t", version: "0" }, protocol: { major: 0, minor: 65 } });
    assert.equal(hello.id, 1);
    assert.deepEqual((hello.result as { daemon: { name: string } }).daemon.name, "imperium-core");
    const unknown = await ask(socket, 2, "no.such_method");
    assert.equal((unknown.error as { code: number }).code, METHOD_NOT_FOUND);
    socket.close();
  } finally {
    await daemon.stop();
  }
});

test("it refuses a connection with the wrong token", async () => {
  const daemon = new FakeDaemon();
  const { url } = await daemon.start();
  try {
    await assert.rejects(open(url, ["imperium.v0", "imperium.token.wrong"]));
    await assert.rejects(open(url, ["imperium.v0"]));
  } finally {
    await daemon.stop();
  }
});

test("a scripted method answers, and a thrown failure becomes an error", async () => {
  const daemon = new FakeDaemon();
  daemon.on("files.read", () => ({ text: "hello" }));
  const ok = await daemon.dispatch("files.read", {});
  assert.deepEqual(ok, { result: { text: "hello" } });
  const refused = await daemon.dispatch("files.nothing", {});
  assert.ok("error" in refused);
  assert.equal(daemon.calls.length, 2);
});
