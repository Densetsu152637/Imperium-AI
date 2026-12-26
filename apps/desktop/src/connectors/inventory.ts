import type { McpListResult } from "@imperium/protocol";

/** A caller bound to the selected daemon, as opposed to the native bridge's local endpoint. */
export type InventoryPeer = {
  call<Result>(method: string, params?: unknown): Promise<Result>;
  daemon?: { server?: boolean } | null;
};

type NativeInventory = (token: string) => Promise<McpListResult | null>;

/** The attached client and its local native token are a matched pair. */
export async function readInventory(
  client: InventoryPeer,
  attached: { client: InventoryPeer | null; token: string } | null,
  native?: NativeInventory,
): Promise<McpListResult> {
  if (native && attached?.client === client && attached.token && !client.daemon?.server) {
    const result = await native(attached.token);
    if (result) return result;
  }
  return client.call<McpListResult>("mcp.list");
}

/** Only the latest refresh on the current view may publish a result or error. */
export function inventoryRequests() {
  let generation = 0;
  return {
    retire() { generation++; },
    async refresh(
      read: () => Promise<McpListResult>,
      show: (inventory: McpListResult) => void,
      fail: (reason: unknown) => void,
    ) {
      const request = ++generation;
      try {
        const inventory = await read();
        if (request === generation) show(inventory);
      } catch (error) {
        if (request === generation) fail(error);
      }
    },
  };
}
