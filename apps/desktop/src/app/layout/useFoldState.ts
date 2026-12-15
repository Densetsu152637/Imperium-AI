// How wide the window is and what is open over the workspace because of it: below 600 px one
// column shows at a time (layout/fold.ts), the rest open as sheets, and the panel editor is off.

import { useEffect, useRef, useState } from "react";

import { isNarrow } from "../../layout/fold";
import { useLayoutWidth } from "../../layout/useWidth";

/** What is open over the workspace: the sidebar, or a panel from a column the window has no room for. */
export type SheetChoice = { kind: "nav" } | { kind: "panel"; id: string } | null;

/** The window's width and the sheet open over the workspace. */
export type FoldState = ReturnType<typeof useFoldState>;

/** Measures the window and holds the open sheet; a window that turns narrow leaves the panel editor. */
export function useFoldState(uiScale: number, editingLayout: boolean, setEditingLayout: (editing: boolean) => void) {
  const layoutWidth = useLayoutWidth(uiScale);
  const narrow = isNarrow(layoutWidth);
  const [sheet, setSheet] = useState<SheetChoice>(null);
  const sidebarButton = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (narrow && editingLayout) setEditingLayout(false);
  }, [narrow, editingLayout, setEditingLayout]);
  return { layoutWidth, narrow, sheet, setSheet, sidebarButton };
}
