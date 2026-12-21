// What the window does as it starts and while it lives: apply the settings, let the loading
// screen go, take keyboard focus, and follow what other windows change.

import { useEffect, type Dispatch, type RefObject, type SetStateAction } from "react";

import { getLayout } from "../layout/state";
import { applySettings, loadSettings, type AppSettings } from "../settings/settings";
import { splashDone } from "../shared/boot";
import { subscribeDoc } from "../shared/store";
import { useLaunchFocus } from "../shared/useWindows";
import { watchBackdrop } from "./backdrop/prerender";

/** What a detached window copies from the main window's layout. */
export type SelectionFollower = {
  setEnvId: Dispatch<SetStateAction<string | null>>;
  setEnvView: Dispatch<SetStateAction<boolean>>;
  setSelected: Dispatch<SetStateAction<string | null>>;
};

/** Runs the window's start-up and following effects. `appRoot` is the element that takes focus at launch. */
export function useWindowLifecycle(
  settings: AppSettings,
  setSettings: Dispatch<SetStateAction<AppSettings>>,
  appRoot: RefObject<HTMLDivElement | null>,
  isDetached: boolean,
  follow: SelectionFollower,
): void {
  const { setEnvId, setEnvView, setSelected } = follow;
  useEffect(() => applySettings(settings), [settings]);

  // The panels have rendered (child effects run first), so the loading screen can fade out.
  useEffect(() => splashDone(), []);
  // Keys such as Ctrl+, and Ctrl+K only reach the window once the document has focus.
  useLaunchFocus(appRoot);
  // The backdrop's gradients are drawn once into a picture, which is cheap to repaint (backdrop/prerender.ts).
  useEffect(() => (appRoot.current ? watchBackdrop(appRoot.current) : undefined), [appRoot]);

  // Settings changed in another window apply here too.
  useEffect(() => subscribeDoc("settings", () => setSettings(loadSettings())), [setSettings]);

  // A detached window follows the main window's selected environment and session.
  useEffect(() => {
    if (!isDetached) return;
    return subscribeDoc("layout", () => {
      const next = getLayout();
      setEnvId(next.environment);
      setEnvView(next.projectView);
      setSelected(next.session);
    });
  }, [isDetached, setEnvId, setEnvView, setSelected]);
}
