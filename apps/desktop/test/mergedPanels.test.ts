// The Environments and Sessions panels became one (src/layout/removedPanels.ts): a saved layout
// keeps the list open, in its place, folded or in its window, as the user had it.
// Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { PROJECTS_PANEL, layoutWithoutRemoved, shapeWithoutRemoved } from "../src/layout/removedPanels.ts";
import type { LayoutShape } from "../src/layout/shapes.ts";

const shape = (left: string[], hidden: string[] = [], modules: LayoutShape["modules"] = {}): LayoutShape => ({
  arrangement: [
    { id: "left", panels: left },
    { id: "main", panels: ["session"] },
  ],
  hidden,
  modules,
});
const left = (result: LayoutShape) => result.arrangement?.[0].panels;

test("the merged panel takes the place of the first of the two the user kept open", () => {
  assert.deepEqual(left(shapeWithoutRemoved(shape(["projects", "sessions", "usage"]))), [PROJECTS_PANEL, "usage"]);
  assert.deepEqual(left(shapeWithoutRemoved(shape(["sessions", "usage", "projects"]))), [PROJECTS_PANEL, "usage"]);
  assert.deepEqual(left(shapeWithoutRemoved(shape(["projects", "usage", "sessions"], ["projects"]))), ["usage", PROJECTS_PANEL]);
});

test("it is open when either was, and closed only when both were", () => {
  assert.deepEqual(shapeWithoutRemoved(shape(["projects", "sessions"], ["projects", "usage"])).hidden, ["usage"]);
  assert.deepEqual(shapeWithoutRemoved(shape(["projects", "sessions"], ["sessions"])).hidden, []);
  assert.deepEqual(shapeWithoutRemoved(shape(["projects", "sessions"], ["sessions", "projects"])).hidden, [PROJECTS_PANEL]);
});

test("modules hosted by either move to it", () => {
  const result = shapeWithoutRemoved(shape(["projects", "sessions"], [], { sessions: ["mod:a:b"], projects: ["mod:c:d"] }));
  assert.deepEqual(result.modules, { [PROJECTS_PANEL]: ["mod:c:d", "mod:a:b"] });
});

test("a layout that names neither is untouched, so a later close stays closed", () => {
  const closed = shape([PROJECTS_PANEL], [PROJECTS_PANEL]);
  assert.deepEqual(shapeWithoutRemoved(closed), closed);
});

test("folded and detached state follows the panels that were open", () => {
  const saved = (collapsed: string[], detached: Record<string, unknown>, hidden: string[] = []) => ({
    ...shape(["projects", "sessions"], hidden),
    overrides: {},
    collapsed,
    detached,
  });
  assert.deepEqual(layoutWithoutRemoved(saved(["sessions"], {}))?.collapsed, []);
  assert.deepEqual(layoutWithoutRemoved(saved(["projects", "sessions"], {}))?.collapsed, [PROJECTS_PANEL]);
  assert.deepEqual(layoutWithoutRemoved(saved(["sessions"], {}, ["projects"]))?.collapsed, [PROJECTS_PANEL]);
  assert.deepEqual(layoutWithoutRemoved(saved([], { sessions: { pinned: true } }))?.detached, {});
  assert.deepEqual(layoutWithoutRemoved(saved([], { sessions: { pinned: true } }, ["projects"]))?.detached, {
    [PROJECTS_PANEL]: { pinned: true },
  });
});

test("a migrated layout is not written again", () => {
  const next = layoutWithoutRemoved({ ...shape(["projects", "sessions"]), overrides: { env1: shape(["sessions"], ["projects"]) }, collapsed: [], detached: {} });
  assert.ok(next);
  assert.deepEqual(left(next.overrides.env1), [PROJECTS_PANEL]);
  assert.equal(layoutWithoutRemoved(next), null);
});
