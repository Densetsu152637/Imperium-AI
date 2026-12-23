// The height a panel keeps when a link leads to it (src/layout/led.ts): which cell of a stack has
// the floor, and where a divider's drag starts while it holds. Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { dragShares, SHARE_FLOOR } from "../src/layout/fold.ts";
import { drawnFloor, drawnShares, LED_MIN, ledCell } from "../src/layout/led.ts";
import { readStylesheet } from "./stylesheet.ts";

const none = () => false;
const near = (actual: number, expected: number, what: string) => assert.ok(Math.abs(actual - expected) < 1e-9, `${what}: ${actual}, expected ${expected}`);

test("the led cell of a stack keeps a floor of LED_MIN, and only that cell", () => {
  assert.equal(ledCell(2, false, none), 2);
  assert.equal(ledCell(undefined, false, none), -1);
  const css = readStylesheet(new URL("../src/styles/shell/columns.css", import.meta.url));
  const rule = /\.split-column > \.split-cell\.led \{\s*min-height: calc\((\d+) \* var\(--px\)\);\s*\}/.exec(css);
  assert.ok(rule, "columns.css gives the led cell of a stack a minimum height");
  assert.equal(Number(rule[1]), LED_MIN);
  assert.equal(css.match(/\.led\b/g)?.length, 1, "nothing else is styled by .led");
});

test("sizes the user set are kept: a stack with saved sizes has no floor, and a folded panel stays folded", () => {
  assert.equal(ledCell(2, true, none), -1);
  assert.equal(ledCell(2, false, (index) => index === 2), -1);
  assert.equal(ledCell(2, false, (index) => index === 1), 2);
});

test("a drag that starts while the floor holds starts from the heights as drawn", () => {
  // Twelve equal shares in 850 px; the led cell is drawn at 192 px, the others share the rest.
  const sizes = Array<number>(12).fill(1 / 12);
  const other = (850 - LED_MIN) / 11;
  const heights = sizes.map((_, index) => (index === 4 ? LED_MIN : other));
  const start = drawnShares(sizes, heights, none);
  near(start[4] * 850, LED_MIN, "the led cell starts at its drawn height");
  near(start[5] * 850, other, "its neighbour too");
  near(start.reduce((sum, share) => sum + share, 0), 1, "the shares still fill the stack");

  // The divider under the led cell, 10 px down and 10 px up: the cell follows the pointer by 10 px.
  const floor = drawnFloor(start[4], start[5]);
  for (const px of [10, -10]) {
    const [led, next] = dragShares([start[4], start[5]], px / 850, [0, 0], floor);
    near(led * 850, LED_MIN + px, `the led cell after ${px} px`);
    near(next * 850, other - px, `its neighbour after ${px} px`);
  }
  // With the usual floor the neighbour, already below it, would have pushed the led cell back at once.
  assert.ok(start[5] < SHARE_FLOOR);
  assert.ok(dragShares([start[4], start[5]], 10 / 850, [0, 0])[0] < start[4]);
});

test("drawn shares leave folded cells their saved share and need a height for every cell", () => {
  const sizes = [0.25, 0.25, 0.5];
  const folded = (index: number) => index === 0;
  const start = drawnShares(sizes, [30, 300, 100], folded);
  near(start[0], 0.25, "the folded cell");
  near(start[1], 0.75 * 0.75, "three quarters of the open room");
  near(start[2], 0.75 * 0.25, "a quarter of the open room");
  assert.deepEqual(drawnShares(sizes, [300, 100], folded), sizes);
  assert.deepEqual(drawnShares(sizes, [0, 0, 0], none), sizes);
});

test("the floor of a drag from drawn shares is the usual one unless a cell is already below it", () => {
  assert.equal(drawnFloor(0.3, 0.2), SHARE_FLOOR);
  assert.equal(drawnFloor(0.3, 0.06), 0.03);
});
