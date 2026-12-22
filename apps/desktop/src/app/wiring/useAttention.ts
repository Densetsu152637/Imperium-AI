// The notices the window raises itself, and what answering one does. Approvals, finished and
// failed turns, and downloads notify from the daemon's notification handlers (connection/).

import { useEffect, useRef } from "react";

import { updateNotice } from "../../shared/attention";
import { acceptsSelect } from "../../mods/selectRequest";
import { markModSwitch } from "../../mods/switchGuard";
import { listenPanelEvents } from "../../shared/panelWindows";
import { focusMainWindow, notify, onNoticeOpened } from "../../shared/notify";
import type { AppState } from "../useAppState";

/** In the main window: an update notifies once its build has downloaded, and an answered notice opens its session. */
export function useAttention({ isDetached, updates, settingsModel, store }: AppState, selectSession: (sessionId: string) => void): void {
  const { settingsRef } = settingsModel;
  const { sessionsRef } = store;
  const announcedUpdate = useRef<string | null>(null);
  const readyVersion = updates?.status.state === "ready" ? updates.status.version : null;
  useEffect(() => {
    if (isDetached || !readyVersion || announcedUpdate.current === readyVersion) return;
    announcedUpdate.current = readyVersion;
    void notify(updateNotice(readyVersion), settingsRef.current);
  }, [readyVersion, isDetached]);

  // Answering a notification brings the main window forward on the session it was about.
  const selectSessionRef = useRef(selectSession);
  selectSessionRef.current = selectSession;
  useEffect(() => {
    if (isDetached) return;
    return onNoticeOpened((notice) => {
      void focusMainWindow();
      if (notice.sessionId && sessionsRef.current[notice.sessionId]) selectSessionRef.current(notice.sessionId);
    });
  }, [isDetached]);

  // A mod in a panel window asked for a session (`sessions.select`): show it and come forward, but only for a listed one.
  useEffect(() => {
    if (isDetached) return;
    return listenPanelEvents((event) => {
      if (event.kind !== "select" || !acceptsSelect(sessionsRef.current, event.sessionId)) return;
      markModSwitch();
      selectSessionRef.current(event.sessionId);
      void focusMainWindow();
    });
  }, [isDetached]);
}
