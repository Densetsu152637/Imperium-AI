// Panels in windows of their own: open a panel wherever it is, and keep the main window's record
// of the detached ones in step with what the user does in their windows.

import { useEffect } from "react";

import type { ModListResult } from "@imperium/protocol";

import { listenPanelEvents, openPanelWindow } from "../../shared/panelWindows";
import type { PanelSet } from "../panels/context";
import type { LayoutModel } from "./useLayoutModel";

/** Shows a panel: brings its window forward when it is detached, else reopens it in the workspace. */
export const openPanel = (layout: LayoutModel, panels: PanelSet) => (id: string) => {
  const spec = panels.findPanel(id);
  if (layout.detached[id] && spec) void openPanelWindow(id, spec.title, layout.detached[id], () => layout.forget(id));
  else layout.togglePanel(id, true);
};

/** How many frames a newly shown panel gets to draw before focus gives up on it. */
const FOCUS_FRAMES = 30;

/**
 * Moves focus into the panel `id` once it is drawn: to its first button (an approval's Allow),
 * else its body. Gives up quietly after `FOCUS_FRAMES` frames (the panel is in a folded column).
 */
export function focusPanelWhenShown(id: string, frames = FOCUS_FRAMES): void {
  const panel = document.querySelector<HTMLElement>(`[data-panel="${id}"] > .panel-body`);
  const target = panel?.querySelector<HTMLElement>("button:not(:disabled)") ?? panel;
  if (target && target.getClientRects().length > 0) {
    if (target === panel && !panel.hasAttribute("tabindex")) panel.setAttribute("tabindex", "-1");
    target.focus();
    return;
  }
  if (frames > 0) requestAnimationFrame(() => focusPanelWhenShown(id, frames - 1));
}

/**
 * Goes to the approvals waiting: shows the Approvals panel (its window, when detached) and moves
 * focus to the first request. Returns false, doing nothing, when none is waiting.
 */
export const goToApprovals = (layout: LayoutModel, panels: PanelSet) => (waiting: number): boolean => {
  if (waiting === 0) return false;
  openPanel(layout, panels)("approvals");
  if (!layout.detached.approvals) focusPanelWhenShown("approvals");
  return true;
};

/** Shows a hidden or detached panel, or hides a docked one. */
export const toggleShortcutPanel = (layout: LayoutModel, panels: PanelSet) => (id: string) => {
  if (layout.detached[id] || layout.shape.hidden.includes(id)) openPanel(layout, panels)(id);
  else layout.closePanel(id);
};

/** In the main window, opens the windows of detached panels and follows what the user does in them. */
export function useDetachedWindows(isDetached: boolean, layout: LayoutModel, panels: PanelSet, mods: ModListResult | null): void {
  const { detached, setDetached, opened, forget } = layout;
  // Open the windows of detached panels: at startup, once their panel exists, and on detaching.
  useEffect(() => {
    if (isDetached) return;
    Object.keys(detached).forEach((id) => {
      const spec = panels.findPanel(id);
      if (opened.current.has(id) || !spec) return;
      opened.current.add(id);
      void openPanelWindow(id, spec.title, detached[id], () => forget(id));
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [detached, mods]);

  // What the user does in a panel window: pin it, move it, dock it.
  useEffect(() => {
    if (isDetached) return;
    return listenPanelEvents((event) => {
      if (event.kind === "dock") forget(event.id);
      else if (event.kind === "pinned" || event.kind === "bounds") {
        setDetached((all) => {
          const current = all[event.id];
          if (!current) return all;
          return { ...all, [event.id]: event.kind === "pinned" ? { ...current, pinned: event.pinned } : { ...current, bounds: event.bounds } };
        });
      }
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
}
