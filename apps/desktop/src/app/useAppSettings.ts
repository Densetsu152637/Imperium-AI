// The window's copy of the app settings and the two ways to change them. The effects that apply
// them and follow other windows are in useWindowLifecycle.ts.

import { useRef, useState, type Dispatch, type RefObject, type SetStateAction } from "react";

import { loadSettings, saveSettings, type AppSettings, type ChangeSettings } from "../settings/settings";

/** The settings as the window holds them. */
export type SettingsModel = {
  settings: AppSettings;
  setSettings: Dispatch<SetStateAction<AppSettings>>;
  /** The latest settings, for handlers set up once (the daemon's notifications). */
  settingsRef: RefObject<AppSettings>;
  /** Replaces the settings and saves them. */
  updateSettings: (next: AppSettings) => void;
  /** For panels that change a setting of their own (model favourites and hidden models). */
  changeSettings: ChangeSettings;
};

/** Holds the settings, loaded from the saved ones. */
export function useAppSettings(): SettingsModel {
  const [settings, setSettings] = useState<AppSettings>(loadSettings);
  const settingsRef = useRef(settings);
  settingsRef.current = settings;
  const updateSettings = (next: AppSettings) => {
    setSettings(next);
    saveSettings(next);
  };
  const changeSettings: ChangeSettings = (change) =>
    setSettings((current) => {
      const next = change(current);
      saveSettings(next);
      return next;
    });
  return { settings, setSettings, settingsRef, updateSettings, changeSettings };
}
