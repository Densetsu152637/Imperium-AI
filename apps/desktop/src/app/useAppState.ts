// The window's state, before anything is connected: the settings, which window this is, the
// sessions and environments, the layout, what is open over the workspace, and the daemon's data.

import { useMemo, useRef, useState } from "react";

import { useSessionStore } from "@imperium/client";
import { useConfirm } from "@imperium/ui";

import { useProjectIcons } from "../environments/projectIcons";
import { useEnvironments } from "../environments/useEnvironments";
import { getLayout } from "../layout/state";
import { ModBus } from "../mods/ModFrame";
import type { SessionSort } from "../panels/NavigationPanels";
import { useToolEffects } from "../sessions/useToolEffects";
import { cachedSessions } from "../shared/cache";
import type { Status } from "../shared/ConnectionBanner";
import { detachedPanelId } from "../shared/panelWindows";
import { useUpdates } from "../shared/UpdateControl";
import { useFoldState } from "./layout/useFoldState";
import { useLayoutModel } from "./layout/useLayoutModel";
import { useAppSettings } from "./useAppSettings";
import { useCollapsedProjects } from "./useCollapsedProjects";
import { useDaemonData } from "./useDaemonData";
import { useFailures } from "./useFailures";
import { useOverlays } from "./useOverlays";

/** Everything the window holds, grouped by what it is about. */
export type AppState = ReturnType<typeof useAppState>;

/** Holds the window's state. A detached window (`?panel=<id>`) shows one panel and follows the main window's selection. */
export function useAppState() {
  const settingsModel = useAppSettings();
  const { settings } = settingsModel;
  const saved = useMemo(() => getLayout(), []);
  // The panel this window shows alone; null in the main window.
  const detachedId = useMemo(detachedPanelId, []);
  const isDetached = detachedId !== null;
  // A detached window follows the main window's selection, so it always restores it.
  const restore = settings.restoreSession || isDetached;
  const [status, setStatus] = useState<Status>({ kind: "connecting" });
  const store = useSessionStore(restore ? saved.session : null, cachedSessions);
  const envs = useEnvironments(restore ? saved.environment : null);
  // A sort saved as "environment" is what every list is now: grouped by project.
  const [sessionSort, setSessionSort] = useState<SessionSort>(saved.sessionSort === "status" ? "status" : "recent");
  const { collapsedProjects, setProjectOpen } = useCollapsedProjects(saved.collapsedProjects, isDetached);
  const client = status.kind === "connected" ? status.client : null;
  const layout = useLayoutModel({ saved, client, envId: envs.envId, envIdRef: envs.envIdRef, selected: store.selected, allSessions: store.allSessions });
  const overlays = useOverlays(isDetached, settings.shortcuts);
  const fold = useFoldState(settings.uiScale, overlays.editingLayout, overlays.setEditingLayout);
  const updates = useUpdates();
  const data = useDaemonData();
  /** What the own tools of a session's harness can do, for the approval cards of its main agent. */
  const toolEffectsOf = useToolEffects({ client, sessions: store.sessions, selected: store.selected, approvals: data.approvals });
  const modBus = useMemo(() => new ModBus(), []);
  const failures = useFailures();
  // The app's own questions (spend past a budget, save a transcript with a warning): ConfirmDialog.
  const [confirmDialog, confirm] = useConfirm();
  // Icons chosen per folder before environments, carried over when folders become environments.
  const folderIcons = useProjectIcons();
  const folderIconsRef = useRef(folderIcons);
  folderIconsRef.current = folderIcons;
  return {
    settingsModel,
    detachedId,
    isDetached,
    status,
    setStatus,
    client,
    store,
    envs,
    sessionSort,
    setSessionSort,
    collapsedProjects,
    setProjectOpen,
    layout,
    overlays,
    fold,
    updates,
    data,
    toolEffectsOf,
    modBus,
    failures,
    confirmDialog,
    confirm,
    folderIconsRef,
  };
}
