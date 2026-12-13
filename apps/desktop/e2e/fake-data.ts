// The data the journeys give the fake daemon: a model table, a review, local models, connectors
// and plugins. Each is typed by `@imperium/protocol`, so a renamed field fails the typecheck.

import type { ModelRow } from "@imperium/protocol";

/** A hosted model with a configured endpoint. */
export function cloudModel(id: string, reasoning: boolean): ModelRow {
  return {
    id,
    spec: `cloud:${id}`,
    alias: null,
    location: "cloud",
    tier: "standard",
    tags: [],
    input_usd_per_mtok: 1,
    output_usd_per_mtok: 2,
    endpoint_configured: true,
    context_window: 100_000,
    enabled: true,
    reasoning,
  };
}

/** Two hosted models: `swift` does not reason, `sage` does. */
export const MODEL_TABLE: ModelRow[] = [cloudModel("swift", false), cloudModel("sage", true)];
