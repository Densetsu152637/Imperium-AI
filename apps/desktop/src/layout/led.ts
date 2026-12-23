// The panel a link led to (files/openAt.ts: a path in the transcript or the terminal, *Open file*,
// *Show diff*) keeps a usable height in its stack: the floor LED_MIN (styles/shell/columns.css),
// which holds for the last such panel only and for as long as the stack has no sizes the user set.
// It is never saved. A divider dragged while the floor holds starts from the heights as drawn, so
// the floor ends without anything moving. Pure, so the rules are tested without a window
// (test/led.test.ts); Columns draws them.

import { SHARE_FLOOR } from "./fold.ts";

/** The least height of a led panel, in the app's pixels (`--px`). */
export const LED_MIN = 192;

/** The cell of a stack that keeps the floor: the led one, unless the user set sizes for the stack or folded that panel; -1 for none. */
export const ledCell = (led: number | undefined, saved: boolean, folded: (index: number) => boolean): number =>
  led === undefined || led < 0 || saved || folded(led) ? -1 : led;

/** The open cells' shares as they are drawn: each one's part of the open cells' height, in the room `sizes` gives the open cells. Folded cells keep theirs. */
export function drawnShares(sizes: number[], heights: number[], folded: (index: number) => boolean): number[] {
  const open = sizes.reduce((sum, size, index) => (folded(index) ? sum : sum + size), 0);
  const room = heights.reduce((sum, height, index) => (folded(index) ? sum : sum + height), 0);
  if (heights.length !== sizes.length || !(room > 0)) return sizes;
  return sizes.map((size, index) => (folded(index) ? size : (heights[index] / room) * open));
}

/** The least share in a drag that starts from drawn shares: the usual floor, or half the smaller cell when one is already below it, so a small neighbour can still give room. */
export const drawnFloor = (first: number, second: number): number => Math.min(SHARE_FLOOR, Math.min(first, second) / 2);
