// What the main window remembers between runs: the selection and the layout, and the sessions as
// last seen for the next time the daemon is away. A detached window writes neither.

import { useEffect } from "react";

import type { EnvironmentInfo } from "@imperium/protocol";
import type { SessionState } from "@imperium/client";

import type { Shapes } from "../layout/shapes";
import { updateLayout, type DetachedPanel } from "../layout/state";
import type { SessionSort } from "../panels/NavigationPanels";
import type { Cache } from "../shared/cache";
import { setDoc } from "../shared/store";

/** What the layout document keeps of the window's state. */
export type RememberedLayout = {
  envId: string | null;
  selected: string | null;
  collapsedProjects: string[];
  shapes: Shapes;
  detached: Record<string, DetachedPanel>;
  sessionSort: SessionSort;
};

/** What the offline cache keeps. */
export type RememberedSessions = { sessions: Record<string, SessionState>; environments: EnvironmentInfo[]; connected: boolean };

/** Saves the layout as it changes, and the sessions and environments while connected. */
export function usePersistence(isDetached: boolean, layout: RememberedLayout, seen: RememberedSessions): void {
  const { envId, selected, collapsedProjects, shapes, detached, sessionSort } = layout;
  const { sessions, environments, connected } = seen;
  // Remember the selection, the arrangement, closed panels, and detached windows. Only the main
  // window writes the layout.
  useEffect(() => {
    if (isDetached) return;
    updateLayout({
      environment: envId,
      session: selected,
      collapsedProjects,
      arrangement: shapes.global.arrangement,
      hidden: shapes.global.hidden,
      modules: shapes.global.modules,
      overrides: shapes.overrides,
      detached,
      sessionSort,
    });
  }, [isDetached, envId, selected, collapsedProjects, shapes, detached, sessionSort]);

  // Remember the sessions as last seen, for the next time the daemon is away.
  useEffect(() => {
    if (!connected || isDetached) return;
    const summaries = Object.values(sessions).map((s) => s.summary);
    setDoc<Cache>("cache", { sessions: summaries, environments, savedAt: Date.now() });
  }, [sessions, environments, connected, isDetached]);
}
