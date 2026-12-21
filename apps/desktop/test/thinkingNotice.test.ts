// A thinking event raises no notification (src/shared/attention.ts). Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import type { SessionEvent } from "@imperium/protocol";

import { sessionNotice } from "../src/shared/attention.ts";

test("a thinking event raises no notification", () => {
  for (const event of [{ type: "thinking_delta", text: "secret" }, { type: "thinking_finished", duration_ms: 1 }] as SessionEvent[]) {
    assert.equal(sessionNotice("s1", "Title", "root", event), null);
  }
});
