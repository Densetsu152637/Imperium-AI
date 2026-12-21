// Connects to the daemon and arranges the default view: Environments and Sessions stacked on the
// left, the session spanning the middle, agents, models, and telemetry stacked on the right.
// The workspace is always shown: while the daemon is away, a banner offers to start or reach it
// and the lists show what was last known, and the layout reopens as the user left it.
// Any panel can be detached into a window of its own, which runs this same component with
// `?panel=<id>`: it connects to the daemon itself but shows only that panel. The main window
// owns the layout and the list of detached panels; see panelWindows.ts.
//
// This file is the composition root. The window's state, connection, actions, panels and views
// are under app/: useAppModel.ts sets them up in order, view/ draws them.

import { workspaceView } from "./app/layout/workspaceView";
import { useAppModel } from "./app/useAppModel";
import { DetachedWindow } from "./app/view/DetachedWindow";
import { MainWindow } from "./app/view/MainWindow";

/** The app's root component: the main window, or one detached panel's window. */
export function App() {
  const app = useAppModel();
  const { state, panels, placement, approvalsWaiting } = app;
  const { detachedId, layout, fold } = state;
  if (detachedId !== null) return <DetachedWindow app={app} id={detachedId} />;

  const view = workspaceView({
    panels,
    placement,
    fold,
    isDetached: (id) => Boolean(layout.detached[id]),
    approvalsWaiting,
    editingLayout: state.overlays.editingLayout,
  });
  // A sheet whose columns came back (the window widened) or went (its panel was closed) is forgotten, not reopened later.
  if (fold.sheet && !view.openSheet) fold.setSheet(null);
  return <MainWindow app={app} view={view} />;
}
