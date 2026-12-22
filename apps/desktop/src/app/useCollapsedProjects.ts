// The folded projects of the Projects panel. Only the main window writes the layout, so a panel
// window sends each fold to it as an event, and the main window applies it to its own copy.

import { useCallback, useEffect, useState } from "react";

import { emitPanelEvent, listenPanelEvents } from "../shared/panelWindows";

export function useCollapsedProjects(saved: unknown, isDetached: boolean) {
  const [collapsedProjects, setCollapsedProjects] = useState<string[]>(() => (Array.isArray(saved) ? saved : []));
  const setProjectOpen = useCallback(
    (projectId: string, open: boolean) => {
      if (isDetached) emitPanelEvent({ kind: "fold", projectId, open });
      setCollapsedProjects((all) => {
        if (open) return all.includes(projectId) ? all.filter((id) => id !== projectId) : all;
        return all.includes(projectId) ? all : [...all, projectId];
      });
    },
    [isDetached],
  );
  useEffect(() => {
    if (isDetached) return;
    return listenPanelEvents((event) => {
      if (event.kind === "fold") setProjectOpen(event.projectId, event.open);
    });
  }, [isDetached, setProjectOpen]);
  return { collapsedProjects, setProjectOpen };
}
