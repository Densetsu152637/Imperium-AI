import assert from "node:assert/strict";
import { test } from "node:test";
import type { McpListResult } from "@imperium/protocol";

import { inventoryRequests, readInventory, type InventoryPeer } from "../src/connectors/inventory.ts";

const inventory = (user_file: string): McpListResult => ({
  user_file, servers: [], agents: [], plugins: [], skills: [], problems: [],
});

function peer(label: string, calls: string[], server = false): InventoryPeer {
  return {
    daemon: { server },
    call<Result>(method: string): Promise<Result> {
      calls.push(label + ":" + method);
      return Promise.resolve(inventory(label) as unknown as Result);
    },
  };
}

test("connector inventory uses the native local route only for the matching selected client", async () => {
  const calls: string[] = [];
  const local = peer("local", calls);
  const remote = peer("remote", calls);
  const host = peer("server-mode", calls, true);
  const attached = { client: local, token: "bound-token" };
  const native = async (token: string) => {
    calls.push("native:" + token);
    return inventory("native result");
  };
  assert.equal((await readInventory(local, attached, native)).user_file, "native result");
  assert.equal((await readInventory(local, attached)).user_file, "local");
  assert.equal((await readInventory(remote, attached, native)).user_file, "remote");
  assert.equal((await readInventory(remote, null, native)).user_file, "remote");
  assert.equal((await readInventory(host, { client: host, token: "server" }, native)).user_file, "server-mode");
  assert.deepEqual(calls, ["native:bound-token", "local:mcp.list", "remote:mcp.list", "remote:mcp.list", "server-mode:mcp.list"]);
});

test("native identity refusal falls back to the selected public client without hiding other failures", async () => {
  const calls: string[] = [];
  const client = peer("explicit-peer", calls);
  const attached = { client, token: "non-local" };
  assert.equal((await readInventory(client, attached, async () => null)).user_file, "explicit-peer");
  await assert.rejects(readInventory(client, attached, async () => { throw new Error("native failure"); }), /native failure/);
  assert.deepEqual(calls, ["explicit-peer:mcp.list"]);
});

test("retired requests and stale failures cannot overwrite newer connector inventory", async () => {
  const requests = inventoryRequests();
  const shown: string[] = [];
  const failures: unknown[] = [];
  const show = (result: McpListResult) => shown.push(result.user_file);
  const fail = (reason: unknown) => failures.push(reason);
  const stale = Promise.withResolvers<McpListResult>();
  const first = requests.refresh(() => stale.promise, show, fail);
  requests.retire();
  await requests.refresh(async () => inventory("new daemon"), show, fail);
  stale.reject(new Error("old daemon interrupted"));
  await first;
  const late = Promise.withResolvers<McpListResult>();
  const second = requests.refresh(() => late.promise, show, fail);
  await requests.refresh(async () => inventory("newer listing"), show, fail);
  late.resolve(inventory("previous listing"));
  await second;
  assert.deepEqual(shown, ["new daemon", "newer listing"]);
  assert.deepEqual(failures, []);
});
