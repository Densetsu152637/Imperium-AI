// Built-in panels that no longer exist, and saved layouts brought up to date without them. A
// layout comes from three places: the persisted global layout with the environments' own
// (state.ts), a preset file imported in Settings → Panels (presets.ts), and a repository's
// `.imperium/layout.json` (projectFile.ts, parsed as a preset). Each drops a removed panel
// wherever it names it, so it neither keeps an empty place in a column nor reopens a window.
// Two panels that became one (the Environments and Sessions panels) are not dropped but carried
// over: the merged panel takes the place, and the open state, of what the user had.
// Pure (test/localModelsDialog.test.ts, test/mergedPanels.test.ts).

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

/** The panel that lists the environments as projects, with their sessions. */
export const PROJECTS_PANEL = "project-list";

/**
 * The panels it replaced: Environments and Sessions. No layout saved since names either, so
 * carrying them over is done once and never undoes a later choice.
 */
const MERGED_PANELS: readonly string[] = ["projects", "sessions"];

const merged = (id: string): boolean => MERGED_PANELS.includes(id);

/** Whether `shape` names one of the panels that were merged. */
const namesMerged = (shape: LayoutShape): boolean =>
  (shape.arrangement ?? []).some((column) => column.panels.some(merged)) ||
  shape.hidden.some(merged) ||
  Object.entries(shape.modules).some(([host, list]) => merged(host) || list.some(merged));

/**
 * The old panel whose place the merged one takes: the first open one in the arrangement, else the
 * first one in it (both closed), else none (the default place).
 */
const slotOf = (shape: LayoutShape): string | undefined => {
  const listed = (shape.arrangement ?? []).flatMap((column) => column.panels).filter(merged);
  return listed.find((id) => !shape.hidden.includes(id)) ?? listed[0];
};

/** `shape` with the two old panels as the one: open when either was, in the slot `slotOf` picks. */
function shapeMerged(shape: LayoutShape): LayoutShape {
  if (!namesMerged(shape)) return shape;
  const slot = slotOf(shape);
  const hidden = shape.hidden.filter((id) => !merged(id));
  if (MERGED_PANELS.every((id) => shape.hidden.includes(id))) hidden.push(PROJECTS_PANEL);
  const hosted = MERGED_PANELS.flatMap((id) => shape.modules[id] ?? []).filter((id) => !merged(id));
  const modules: Modules = Object.fromEntries(Object.entries(shape.modules).filter(([host]) => !merged(host)));
  if (hosted.length > 0) modules[PROJECTS_PANEL] = hosted;
  return {
    arrangement:
      shape.arrangement &&
      shape.arrangement.map((column) => ({
        id: column.id,
        panels: column.panels.flatMap((id) => (id === slot ? [PROJECTS_PANEL] : merged(id) ? [] : [id])),
      })),
    hidden,
    modules,
  };
}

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

/** Whether `shape` names a removed or merged panel anywhere. */
export function namesRemoved(shape: LayoutShape): boolean {
  return (
    namesMerged(shape) ||
    (shape.arrangement ?? []).some((column) => column.panels.some(removed)) ||
    shape.hidden.some(removed) ||
    Object.entries(shape.modules).some(([host, list]) => removed(host) || list.some(removed))
  );
}

/** `shape` without the removed panels and with the merged ones carried over: columns stay (even when left empty), the rest keep their order. */
export function shapeWithoutRemoved(named: LayoutShape): LayoutShape {
  const shape = shapeMerged(named);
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
 * Folded and detached state for the merged panel: it stays folded, or in a window, only when every
 * old panel that was open was; with both closed, when either was.
 */
function carried(layout: PanelLayout, has: (id: string) => boolean): boolean {
  const open = MERGED_PANELS.filter((id) => !layout.hidden.includes(id));
  return open.length > 0 ? open.every(has) : MERGED_PANELS.some(has);
}

/**
 * The persisted layout without the removed panels, global and per environment, folded panels and
 * windows included; `null` when it names none, so the caller writes it back only when it changed.
 */
export function layoutWithoutRemoved<T extends PanelLayout>(layout: T): T | null {
  const stale =
    namesRemoved(layout) ||
    Object.values(layout.overrides).some(namesRemoved) ||
    layout.collapsed.some((id) => removed(id) || merged(id)) ||
    Object.keys(layout.detached).some((id) => removed(id) || merged(id));
  if (!stale) return null;
  const overrides: Overrides = {};
  for (const [environment, shape] of Object.entries(layout.overrides)) {
    Object.defineProperty(overrides, environment, { value: shapeWithoutRemoved(shape), enumerable: true, writable: true, configurable: true });
  }
  const collapsed = layout.collapsed.filter((id) => !removed(id) && !merged(id));
  if (carried(layout, (id) => layout.collapsed.includes(id))) collapsed.push(PROJECTS_PANEL);
  const detached = Object.fromEntries(Object.entries(layout.detached).filter(([id]) => !removed(id) && !merged(id)));
  if (carried(layout, (id) => Object.hasOwn(layout.detached, id))) {
    const from = MERGED_PANELS.find((id) => Object.hasOwn(layout.detached, id) && !layout.hidden.includes(id)) ?? MERGED_PANELS.find((id) => Object.hasOwn(layout.detached, id));
    if (from) detached[PROJECTS_PANEL] = layout.detached[from];
  }
  return {
    ...layout,
    ...shapeWithoutRemoved(layout),
    overrides,
    collapsed,
    detached,
  };
}
