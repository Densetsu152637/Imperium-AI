// Whether a tooltip's anchor is still on screen (src/floating.ts anchorVisible): inside the window
// and inside every scrolling ancestor that clips it. Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { anchorVisible } from "../src/floating.ts";

const viewport = { width: 1440, height: 900 };
const panel = { left: 1080, top: 400, right: 1440, bottom: 500 };

test("an anchor inside its panel and the window is visible", () => {
  assert.equal(anchorVisible({ left: 1100, top: 420, right: 1180, bottom: 440 }, [panel], viewport), true);
  // Partly in view still counts.
  assert.equal(anchorVisible({ left: 1100, top: 490, right: 1180, bottom: 510 }, [panel], viewport), true);
});

test("an anchor scrolled out of its panel is gone, though the window still holds it", () => {
  assert.equal(anchorVisible({ left: 1100, top: 520, right: 1180, bottom: 540 }, [panel], viewport), false);
  assert.equal(anchorVisible({ left: 1100, top: 360, right: 1180, bottom: 400 }, [panel], viewport), false);
});

test("every clipping ancestor counts, and so does the window", () => {
  const pane = { left: 1100, top: 0, right: 1300, bottom: 2000 };
  assert.equal(anchorVisible({ left: 1310, top: 420, right: 1380, bottom: 440 }, [pane, panel], viewport), false);
  assert.equal(anchorVisible({ left: 100, top: 950, right: 180, bottom: 970 }, [], viewport), false);
});
