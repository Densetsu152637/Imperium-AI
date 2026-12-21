// Every panel the app has, built from this render's state.

import type { PanelCtx, PanelSet } from "./context";
import { modPanels } from "./modPanels";
import { environmentsPanel, sessionsPanel } from "./navPanels";
import { sessionPanel } from "./sessionPanel";
import { approvalsPanel, sidePanels } from "./sidePanels";

/** Builds the panels in the order they are laid out: left, approvals, session, right. */
export function panelSet(ctx: PanelCtx): PanelSet {
  const leftPanels = [environmentsPanel(ctx), sessionsPanel(ctx), ...modPanels(ctx, "left")];
  const approvals = approvalsPanel(ctx);
  const session = sessionPanel(ctx);
  const rightPanels = [...sidePanels(ctx), ...modPanels(ctx, "right")];
  const everyPanel = [...leftPanels, approvals, session, ...rightPanels];
  return {
    leftPanels,
    approvalsPanel: approvals,
    sessionPanel: session,
    rightPanels,
    everyPanel,
    findPanel: (id) => everyPanel.find((panel) => panel.id === id),
  };
}
