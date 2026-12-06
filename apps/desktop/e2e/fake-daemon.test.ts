// The fake daemon's own checks: it must behave like the daemon where the app depends on it, or
// the browser checks prove nothing.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { FakeDaemon, HANDSHAKE_REQUIRED, INTERNAL_ERROR, METHOD_NOT_FOUND, PROTOCOL, RpcFailure } from "./fake-daemon.ts";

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

const HELLO = { client: { name: "t", version: "0" }, protocol: PROTOCOL };

test("it answers the handshake and then refuses an unknown method", async () => {
  const daemon = new FakeDaemon();
  const { url, token } = await daemon.start();
  try {
    const socket = await open(url, ["imperium.v0", `imperium.token.${token}`]);
    const hello = await ask(socket, 1, "system.handshake", HELLO);
    assert.equal(hello.id, 1);
    assert.equal((hello.result as { daemon: { name: string } }).daemon.name, "imperium-core");
    const unknown = await ask(socket, 2, "no.such_method");
    assert.equal((unknown.error as { code: number }).code, METHOD_NOT_FOUND);
    socket.close();
  } finally {
    await daemon.stop();
  }
});

test("any method before the handshake is refused, on its own connection", async () => {
  const daemon = new FakeDaemon();
  const { url, token } = await daemon.start();
  try {
    const first = await open(url, ["imperium.v0", `imperium.token.${token}`]);
    const early = await ask(first, 1, "session.list");
    assert.equal((early.error as { code: number }).code, HANDSHAKE_REQUIRED);
    await ask(first, 2, "system.handshake", HELLO);
    assert.ok("result" in (await ask(first, 3, "session.list")));
    // Another connection has not shaken hands, whatever the first did.
    const second = await open(url, ["imperium.v0", `imperium.token.${token}`]);
    assert.equal(((await ask(second, 1, "session.list")).error as { code: number }).code, HANDSHAKE_REQUIRED);
    first.close();
    second.close();
  } finally {
    await daemon.stop();
  }
});

test("a connection with the wrong token, or none, is refused with 401 before it opens", async () => {
  const daemon = new FakeDaemon();
  const { url } = await daemon.start();
  try {
    await assert.rejects(open(url, ["imperium.v0", "imperium.token.wrong"]));
    await assert.rejects(open(url, ["imperium.v0"]));
    const status = await new Promise<number>((resolve, reject) => {
      import("node:http")
        .then(({ request }) => {
          const upgrade = request(url.replace("ws:", "http:"), {
            headers: { Connection: "Upgrade", Upgrade: "websocket", "Sec-WebSocket-Version": "13", "Sec-WebSocket-Key": "AAAAAAAAAAAAAAAAAAAAAA==", "Sec-WebSocket-Protocol": "imperium.v0" },
          });
          upgrade.on("response", (response) => resolve(response.statusCode ?? 0));
          upgrade.on("error", reject);
          upgrade.end();
        })
        .catch(reject);
    });
    assert.equal(status, 401);
  } finally {
    await daemon.stop();
  }
});

test("a scripted method answers, a failure keeps its code and data, and any other throw is internal", async () => {
  const daemon = new FakeDaemon();
  daemon.on("files.read", () => ({ text: "hello" }));
  daemon.on("files.refused", () => {
    throw new RpcFailure(-32005, "not for this client", { why: "phone" });
  });
  daemon.on("files.broken", () => {
    throw new Error("boom");
  });
  assert.deepEqual(await daemon.dispatch("files.read", {}), { result: { text: "hello" } });
  assert.deepEqual(await daemon.dispatch("files.refused", {}), { error: { code: -32005, message: "not for this client", data: { why: "phone" } } });
  assert.deepEqual(await daemon.dispatch("files.broken", {}), { error: { code: INTERNAL_ERROR, message: "boom" } });
  const missing = await daemon.dispatch("files.nothing", {});
  assert.ok("error" in missing && missing.error.code === METHOD_NOT_FOUND);
  assert.equal(daemon.calls.length, 4);
});

test("the protocol version it reports is the crate's", () => {
  const source = readFileSync(fileURLToPath(new URL("../../../crates/imperium-protocol/src/lib.rs", import.meta.url)), "utf8");
  const block = source.slice(source.indexOf("pub const PROTOCOL_VERSION"));
  const major = Number(/major:\s*(\d+)/.exec(block)?.[1]);
  const minor = Number(/minor:\s*(\d+)/.exec(block)?.[1]);
  assert.deepEqual(PROTOCOL, { major, minor }, "update PROTOCOL in fake-daemon.ts");
});
