// Built-in panels that no longer exist, and saved layouts brought up to date without them. A
// layout comes from three places: the persisted global layout with the environments' own
// (state.ts), a preset file imported in Settings → Panels (presets.ts), and a repository's
// `.imperium/layout.json` (projectFile.ts, parsed as a preset). Each drops a removed panel
// wherever it names it, so it neither keeps an empty place in a column nor reopens a window.
// Pure (test/localModelsDialog.test.ts).

import type { Arrangement } from "./arrangement.ts";
import type { Modules } from "./placement.ts";
import type { LayoutShape, Overrides } from "./shapes.ts";

/**
 * `pet`: the Nursery mod's panel replaced it. `local-models`: the model configuration dialog's
 * Local models page replaced it (the titlebar's Local models button, the palette's "Open Local
 * models").
 */
export const REMOVED_PANELS: readonly string[] = ["pet", "local-models"];

const removed = (id: string): boolean => REMOVED_PANELS.includes(id);

function arrangementWithout(arrangement: Arrangement | null): Arrangement | null {
  return arrangement && arrangement.map((column) => ({ id: column.id, panels: column.panels.filter((id) => !removed(id)) }));
}

/** Modules hosted by a removed panel go back to their own place; a removed module is dropped. */
function modulesWithout(modules: Modules): Modules {
  const result: Modules = {};
  for (const [host, list] of Object.entries(modules)) {
    if (removed(host)) continue;
    const kept = list.filter((id) => !removed(id));
    if (kept.length > 0) result[host] = kept;
  }
  return result;
}

/** Whether `shape` names a removed panel anywhere. */
export function namesRemoved(shape: LayoutShape): boolean {
  return (
    (shape.arrangement ?? []).some((column) => column.panels.some(removed)) ||
    shape.hidden.some(removed) ||
    Object.entries(shape.modules).some(([host, list]) => removed(host) || list.some(removed))
  );
}

/** `shape` without the removed panels: columns stay (even when left empty), the rest keep their order. */
export function shapeWithoutRemoved(shape: LayoutShape): LayoutShape {
  return {
    arrangement: arrangementWithout(shape.arrangement),
    hidden: shape.hidden.filter((id) => !removed(id)),
    modules: modulesWithout(shape.modules),
  };
}

/** The parts of the persisted layout (state.ts `Layout`) that name panels. */
export type PanelLayout = LayoutShape & {
  overrides: Overrides;
  collapsed: string[];
  detached: Record<string, unknown>;
};

/**
 * The persisted layout without the removed panels, global and per environment, folded panels and
 * windows included; `null` when it names none, so the caller writes it back only when it changed.
 */
export function layoutWithoutRemoved<T extends PanelLayout>(layout: T): T | null {
  const stale =
    namesRemoved(layout) ||
    Object.values(layout.overrides).some(namesRemoved) ||
    layout.collapsed.some(removed) ||
    Object.keys(layout.detached).some(removed);
  if (!stale) return null;
  const overrides: Overrides = {};
  for (const [environment, shape] of Object.entries(layout.overrides)) {
    Object.defineProperty(overrides, environment, { value: shapeWithoutRemoved(shape), enumerable: true, writable: true, configurable: true });
  }
  return {
    ...layout,
    ...shapeWithoutRemoved(layout),
    overrides,
    collapsed: layout.collapsed.filter((id) => !removed(id)),
    detached: Object.fromEntries(Object.entries(layout.detached).filter(([id]) => !removed(id))),
  };
}
