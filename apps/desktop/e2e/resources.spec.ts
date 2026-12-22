// The Resources panel's low-memory watchdog events and per-process rows.

import { expect, test } from "./fixtures.ts";
import { openApp, panel } from "./journeys/journey.ts";

const GIB = 1024 ** 3;

test.use({ viewport: { width: 1440, height: 900 }, store: { layout: { environment: "env-demo", session: "s1" } } });

test("the Resources panel shows the watchdog's event and each process against its cap", async ({ page, daemon }) => {
  daemon.on("system.resources", () => ({
    taken_at_ms: 0,
    cpu: { total_percent: 0, per_core: [0] },
    memory: { ram_used_bytes: GIB, ram_total_bytes: 8 * GIB, swap_used_bytes: 0, swap_total_bytes: 0 },
    gpus: [],
    processes: [],
    local_models: [],
    endpoints: [],
    units: [{ class: "command", name: "cargo", session_id: "s1", memory_bytes: GIB, memory_cap_bytes: 4 * GIB, processes: 3, background: true, lingering: false }],
    watchdog_events: [{ id: 1, at_ms: 0, message: "Low memory: stopped tool (mcp), which used 2.0 GiB." }],
  }));
  await openApp(page);
  const resources = panel(page, "Resources");
  await expect(resources).toContainText("Low memory: stopped tool (mcp), which used 2.0 GiB.");
  await expect(resources).toContainText("cargo");
  await expect(resources).toContainText("1.0 GiB / 4.0 GiB");
});
