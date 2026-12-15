// What the panel builders work with, and what they produce: every panel the app has, in the
// order they are laid out. The main window docks the ones not closed or detached; a detached
// window shows just its own.

import type { FilesModel } from "../../files/useFiles";
import type { PanelSpec } from "../../layout/Columns";
import type { SessionActions } from "../sessions/useSessionActions";
import type { AppState } from "../useAppState";
import type { DaemonLink } from "../useDaemonLink";
import type { WorkspaceActions } from "../workspaceActions";

/** The window's state and actions as of this render, for the panels' contents. */
export type PanelCtx = {
  state: AppState;
  link: Pick<DaemonLink, "mainMods" | "modHost">;
  actions: SessionActions;
  workspace: WorkspaceActions;
  /** The Files panel's state, held by the window so its header menu and the palette reach the open file. */
  files: FilesModel;
};

/** Every panel of the app. */
export type PanelSet = {
  leftPanels: PanelSpec[];
  /** Shown in the main window only while something waits, but a detached one stays. */
  approvalsPanel: PanelSpec;
  sessionPanel: PanelSpec;
  rightPanels: PanelSpec[];
  everyPanel: PanelSpec[];
  findPanel: (id: string) => PanelSpec | undefined;
};
