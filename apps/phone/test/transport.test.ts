import assert from "node:assert/strict";
import { test } from "node:test";

import { DaemonClient, RpcError } from "@imperium/client";

import { BridgeFailure, describe, toError } from "../src/bridge/errors.ts";
import { TauriTransport } from "../src/bridge/transport.ts";

test("calls go to the transport's own computer", async () => {
  const calls: unknown[] = [];
  const native = {
    call: async (...args: unknown[]) => {
      calls.push(args);
      return { sessions: [] };
    },
  };
  const client = new DaemonClient(new TauriTransport(native, "computer-1"));
  assert.deepEqual(await client.call("session.list"), { sessions: [] });
  assert.deepEqual(calls, [["computer-1", "session.list", {}]]);
});

test("notifications reach the listeners until the connection is lost", async () => {
  const transport = new TauriTransport({ call: async () => null }, "a");
  const seen: unknown[] = [];
  let closed = 0;
  transport.onNotification(({ method, params }) => seen.push([method, params]));
  transport.onClose(() => {
    closed += 1;
  });
  transport.receive("x", { n: 1 });
  transport.lost();
  transport.lost();
  transport.receive("x", { n: 2 });
  assert.deepEqual(seen, [["x", { n: 1 }]]);
  assert.equal(closed, 1);
  await assert.rejects(transport.call("session.list"));
});

test("a computer's error answer is an RpcError, and the phone's own failure is not", () => {
  const answered = toError({ kind: "rpc", message: "not allowed", rpc: { code: -32005, message: "not allowed", data: { a: 1 } } });
  assert.ok(answered instanceof RpcError);
  assert.equal(answered.code, -32005);
  const failed = toError({ kind: "certificate_changed", message: "this computer's certificate changed: re-pair" });
  assert.ok(failed instanceof BridgeFailure);
  assert.equal(failed.kind, "certificate_changed");
  assert.equal(describe(failed), "This computer's certificate changed: re-pair.");
  assert.equal(describe("odd"), "Odd.");
});
