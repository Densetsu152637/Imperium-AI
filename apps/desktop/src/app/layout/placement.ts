// Where each panel is drawn in the main window: the columns the layout gives, which panels are
// on screen, which mods' panels show inside a host panel, and the edits that move a panel.

import { addColumn, reconcile, removeColumn, sameArrangement, type Arrangement, type DropTarget } from "../../layout/arrangement";
import type { PanelSpec } from "../../layout/Columns";
import { applyMove, panelMoves } from "../../layout/moves";
import { activeModules, canHost, dropPanel, sameModules, type Modules } from "../../layout/placement";
import { editShape } from "../../layout/shapes";
import type { PanelSet } from "../panels/context";
import type { LayoutModel } from "./useLayoutModel";

/** What the placement is worked out from. */
export type PlacementInputs = {
  panels: PanelSet;
  layout: LayoutModel;
  /** How many approvals wait: the Approvals panel is on screen only while one does. */
  approvalsWaiting: boolean;
  /** Whether the panel editor is on. */
  editingLayout: boolean;
};

/** The placement of this render and the edits to it. */
export type Placement = ReturnType<typeof workspacePlacement>;

/** What a drop or a menu move produced. */
type Placed = { arrangement: Arrangement; modules: Modules; openWindow: boolean };

/** Modules are the panels mods contribute; built-in panels host them and are never modules themselves. */
export const isModule = (id: string) => id.startsWith("mod:");

const newColumnId = () => `column-${Date.now().toString(36)}`;

/**
 * The default arrangement: environments and sessions on the left, the session in the middle,
 * the rest on the right. The saved one (from the panel editor) wins, with new panels added.
 */
const defaultArrangement = ({ leftPanels, approvalsPanel, sessionPanel, rightPanels }: PanelSet): Arrangement => [
  { id: "left", panels: [...leftPanels.map((panel) => panel.id), approvalsPanel.id] },
  { id: "main", panels: [sessionPanel.id] },
  { id: "right", panels: rightPanels.map((panel) => panel.id) },
];

/** Where things are now: the columns, what is on screen, and the modules drawn inside their hosts. */
function placementView({ panels, layout, approvalsWaiting }: PlacementInputs) {
  const { hidden, modules } = layout.shape;
  const layoutColumns = reconcile(layout.shape.arrangement, defaultArrangement(panels));
  /** Whether a panel is on screen in the main window: it exists, is not closed or in a window, and approvals have something to show. */
  const onScreen = (id: string) =>
    panels.findPanel(id) !== undefined && !hidden.includes(id) && !layout.detached[id] && (id !== panels.approvalsPanel.id || approvalsWaiting);
  /** The modules drawn inside their hosts now: a module whose host is closed or in a window shows in its own column place instead. */
  const hostedNow = activeModules(
    modules,
    (host) => onScreen(host) && canHost(host, "mod:", isModule),
    (module) => onScreen(module) && isModule(module),
  );
  return { layoutColumns, onScreen, hostedNow, hostedIds: new Set(Object.values(hostedNow).flat()) };
}

/** Works out the placement and binds the edits that change it. */
export function workspacePlacement(inputs: PlacementInputs) {
  const { panels, layout, editingLayout } = inputs;
  const { modules } = layout.shape;
  const { closePanel, detach } = layout;
  const view = placementView(inputs);
  const { layoutColumns, onScreen, hostedNow, hostedIds } = view;

  /** Keeps the placement a drop or a menu move produced; a panel sent to a window opens it. */
  const commitPlacement = (result: Placed, panel: string) => {
    const changedArrangement = !sameArrangement(result.arrangement, layoutColumns);
    const changedModules = !sameModules(result.modules, modules);
    if (changedArrangement || changedModules) {
      layout.setShapes((all) => editShape(all, layout.envIdRef.current, { arrangement: result.arrangement, modules: result.modules }));
    }
    if (result.openWindow) detach(panel);
  };
  /** The keyboard alternatives to dragging `id`: its ⋯ menu's *Move…* entries (layout/moves.ts). */
  const movesOf = (id: string) =>
    panelMoves({ placement: { arrangement: layoutColumns, modules: hostedNow }, panel: id, shown: onScreen, title: (other) => panels.findPanel(other)?.title ?? other, isModule }).map(
      (move) => ({
        label: move.label,
        onSelect: () => commitPlacement(applyMove({ arrangement: layoutColumns, modules }, id, move, newColumnId, isModule), id),
      }),
    );
  /** A panel as the workspace draws it: it can be moved, closed (not the session) and detached. */
  const decorate = (panel: PanelSpec): PanelSpec => ({
    ...panel,
    onClose: panel.id === panels.sessionPanel.id ? undefined : () => closePanel(panel.id),
    onDetach: () => detach(panel.id),
    moves: movesOf(panel.id),
    module: isModule(panel.id),
    host: !isModule(panel.id) && panel.id !== panels.sessionPanel.id,
    hosted: (hostedNow[panel.id] ?? []).flatMap((id) => {
      const spec = panels.findPanel(id);
      return spec ? [{ ...spec, onClose: () => closePanel(id), onDetach: () => detach(id), moves: movesOf(id) }] : [];
    }),
  });
  /** Keeps an arrangement the editor changed; an unchanged one is not written. */
  const arrange = (next: Arrangement) => {
    if (!sameArrangement(next, layoutColumns)) layout.setArrangement(next);
  };
  return {
    layoutColumns,
    decorate,
    /** Leaves out closed, detached and hosted panels and lets the rest be moved, closed or detached. */
    visible: (shown: PanelSpec[]) => shown.filter((panel) => onScreen(panel.id) && !hostedIds.has(panel.id)).map(decorate),
    /** A panel dropped in the editor: from a column or from its own window (which docks it first). */
    dropInEditor: (panel: string, target: DropTarget) => {
      if (layout.detached[panel]) layout.dock(panel);
      commitPlacement(dropPanel({ arrangement: layoutColumns, modules }, panel, target, editingLayout, newColumnId, isModule), panel);
    },
    addColumn: () => arrange(addColumn(layoutColumns, editingLayout, newColumnId)),
    removeColumn: (column: string, shown: (panel: string) => boolean) => arrange(removeColumn(layoutColumns, column, shown, editingLayout)),
  };
}
