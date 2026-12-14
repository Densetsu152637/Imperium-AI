import assert from "node:assert/strict";
import test from "node:test";
import { cropRect, draw, type DrawTarget, type Strip } from "../src/index.ts";

const strip: Strip<string> = { image: "strip", width: 96, height: 32, frames: 3 };

test("cropRect cuts one cell from the strip", () => {
  assert.deepEqual(cropRect(strip, 0), { sx: 0, sy: 0, sw: 32, sh: 32 });
  assert.deepEqual(cropRect(strip, 2), { sx: 64, sy: 0, sw: 32, sh: 32 });
});

test("cropRect clamps a frame outside the strip", () => {
  assert.equal(cropRect(strip, 7).sx, 64);
  assert.equal(cropRect(strip, -1).sx, 0);
  assert.equal(cropRect({ width: 10, height: 5, frames: 0 }, 3).sw, 10);
});

function recorder(): { ctx: DrawTarget<string>; log: unknown[] } {
  const log: unknown[] = [];
  let smoothing = true;
  const ctx: DrawTarget<string> = {
    get imageSmoothingEnabled() {
      return smoothing;
    },
    set imageSmoothingEnabled(v: boolean) {
      smoothing = v;
      log.push(["smoothing", v]);
    },
    drawImage(...args) {
      log.push(["draw", smoothing, ...args]);
    },
  };
  return { ctx, log };
}

test("draw turns smoothing off before every draw and scales by nearest neighbour", () => {
  const { ctx, log } = recorder();
  assert.deepEqual(draw(ctx, strip, 1, 3), { width: 96, height: 96 });
  ctx.imageSmoothingEnabled = true; // a canvas resize resets it
  draw(ctx, strip, 2, 2);
  assert.deepEqual(log, [
    ["smoothing", false],
    ["draw", false, "strip", 32, 0, 32, 32, 0, 0, 96, 96],
    ["smoothing", true],
    ["smoothing", false],
    ["draw", false, "strip", 64, 0, 32, 32, 0, 0, 64, 64],
  ]);
});
