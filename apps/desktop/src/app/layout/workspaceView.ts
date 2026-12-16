// What the main window draws from the placement and its width: the columns it has room for, the
// sidebar and the "More panels" a narrower window folds away, and the sheet open over the workspace.

import { visibleColumns } from "../../layout/arrangement";
import type { ColumnSpec, PanelSpec } from "../../layout/Columns";
import { classifyColumns, foldColumns, type Fold } from "../../layout/fold";
import type { PanelSet } from "../panels/context";
import type { Placement } from "./placement";
import type { FoldState, SheetChoice } from "./useFoldState";

/** What the view is worked out from. */
export type WorkspaceViewInputs = {
  panels: PanelSet;
  placement: Placement;
  fold: Pick<FoldState, "layoutWidth" | "narrow" | "sheet" | "setSheet">;
  /** Whether a panel is in a window of its own. */
  isDetached: (id: string) => boolean;
  approvalsWaiting: boolean;
  editingLayout: boolean;
};

/** The main window's workspace as it is drawn this render. */
export type WorkspaceView = ReturnType<typeof workspaceView>;

/** The folded column that is open as a sheet, and from where (Columns moves that cell to the window's edge). */
type SheetColumn = { column: string; panel?: string; label: string; heading: string; side: "left" | "right"; full: boolean; onClose: () => void };

/** The panels on screen, by id, as the workspace draws them; the session spans its column. */
const shownPanelsOf = ({ panels, placement, isDetached, approvalsWaiting }: WorkspaceViewInputs): Map<string, PanelSpec> => {
  const { leftPanels, approvalsPanel, sessionPanel, rightPanels } = panels;
  const shown = placement.visible([...leftPanels, ...(approvalsWaiting ? [approvalsPanel] : []), ...rightPanels]);
  const session: [string, PanelSpec][] = isDetached(sessionPanel.id) ? [] : [[sessionPanel.id, { ...placement.decorate(sessionPanel), span: true }]];
  return new Map<string, PanelSpec>([...shown.map((panel): [string, PanelSpec] => [panel.id, panel]), ...session]);
};

/** The columns the window can show; the panel editor shows them all, to drag between. */
const foldOf = (columns: ColumnSpec[], layoutWidth: number, editingLayout: boolean): Fold =>
  editingLayout
    ? { narrow: false, shown: columns.map((column) => column.id), folded: [] as string[] }
    : foldColumns(layoutWidth, classifyColumns(columns.map((column) => ({ id: column.id, span: column.panels.some((panel) => panel.span) }))));

/** Which folded panels are the sidebar and which are in "More panels". */
const foldedPanels = (columns: ColumnSpec[], fold: Fold) => {
  const sessionColumn = columns.findIndex((column) => column.panels.some((panel) => panel.span));
  const foldedColumns = columns.filter((column) => fold.folded.includes(column.id));
  // Below 600 px the columns left of the session are the sidebar; every other folded panel is in "More panels".
  // (One column: the first one left of the session; another one's panels are in More panels.)
  const navColumns = fold.narrow ? foldedColumns.filter((column) => columns.indexOf(column) < sessionColumn).slice(0, 1) : [];
  const morePanels = foldedColumns.filter((column) => !navColumns.includes(column)).flatMap((column) => column.panels);
  return { navColumns, morePanels, navPanels: navColumns.flatMap((column) => column.panels) };
};

/** The sheet that can still be shown: one whose columns came back (the window widened) or went (its panel was closed) is none. */
const openSheetOf = (sheet: SheetChoice, navPanels: PanelSpec[], morePanels: PanelSpec[]): SheetChoice =>
  sheet?.kind === "nav" ? (navPanels.length > 0 ? sheet : null) : sheet && morePanels.some((panel) => panel.id === sheet.id) ? sheet : null;

/** Works out what the main window's workspace shows. */
export function workspaceView(inputs: WorkspaceViewInputs) {
  const { placement, editingLayout } = inputs;
  const { layoutWidth, narrow, sheet, setSheet } = inputs.fold;
  const shownPanels = shownPanelsOf(inputs);
  const columns: ColumnSpec[] = visibleColumns(placement.layoutColumns, (id) => shownPanels.get(id), editingLayout);
  const fold = foldOf(columns, layoutWidth, editingLayout);
  const { navColumns, morePanels, navPanels } = foldedPanels(columns, fold);
  const openSheet = openSheetOf(sheet, navPanels, morePanels);
  const sheetPanel = openSheet?.kind === "panel" ? morePanels.find((panel) => panel.id === openSheet.id) : undefined;
  const closeSheet = () => setSheet(null);
  const sheetColumn: SheetColumn | undefined =
    openSheet?.kind === "nav"
      ? { column: navColumns[0].id, label: "Sidebar", heading: "Sidebar", side: "left", full: false, onClose: closeSheet }
      : sheetPanel
        ? {
            column: columns.find((column) => column.panels.some((panel) => panel.id === sheetPanel.id))?.id ?? "",
            panel: sheetPanel.id,
            label: sheetPanel.title,
            heading: "More panels",
            side: "right",
            full: narrow,
            onClose: closeSheet,
          }
        : undefined;
  return { shownPanels, columns, fold, navPanels, morePanels, openSheet, sheetPanel, sheetColumn, closeSheet };
}
