// The Data section: where the app keeps its files, and resetting the app's settings.

import { useEffect, useState } from "react";
import { Notice, useConfirm } from "@imperium/ui";
import { Row } from "../components/SettingsRow";
import { DEFAULT_SETTINGS, type AppSettings } from "./settings";
import { FIELDS } from "./fields";
import { storeFolder } from "../shared/store";

/** The app settings that differ from their defaults; the tour and first-use tips are not settings. */
export function changedSettings(settings: AppSettings): (keyof AppSettings)[] {
  return (Object.keys(DEFAULT_SETTINGS) as (keyof AppSettings)[]).filter(
    (key) => key !== "tour" && key !== "tipsSeen" && JSON.stringify(settings[key]) !== JSON.stringify(DEFAULT_SETTINGS[key]),
  );
}

/** The changed settings by name, for the reset question: "Theme, Density and 3 more". */
export function changedNames(keys: readonly (keyof AppSettings)[]): string {
  const names = keys.map((key) => FIELDS.find((field) => field.key === key)?.label ?? NAMES[key] ?? "another setting");
  const unique = [...new Set(names)];
  if (unique.length <= 3) return unique.length <= 1 ? (unique[0] ?? "") : `${unique.slice(0, -1).join(", ")} and ${unique[unique.length - 1]}`;
  return `${unique.slice(0, 3).join(", ")} and ${unique.length - 3} more`;
}

/** Names of app settings that have no row of their own in FIELDS. */
const NAMES: Partial<Record<keyof AppSettings, string>> = { shortcuts: "Keyboard shortcuts" };

/** The settings after a reset: every default, keeping the tour and the tips seen. */
export function resetSettings(settings: AppSettings): AppSettings {
  return { ...DEFAULT_SETTINGS, tour: settings.tour, tipsSeen: settings.tipsSeen };
}

export function DataSection({
  userFile,
  settings,
  onChange,
  onResetLayout,
}: {
  userFile: string | null;
  settings: AppSettings;
  onChange: (settings: AppSettings) => void;
  onResetLayout: () => void;
}) {
  const [folder, setFolder] = useState<string | null>(null);
  // The settings as they were before the last reset, until Undo or another change.
  const [undo, setUndo] = useState<{ before: AppSettings; after: AppSettings } | null>(null);
  const [confirmDialog, confirm] = useConfirm();
  useEffect(() => {
    storeFolder().then(setFolder, () => setFolder(null));
  }, []);
  const changed = changedSettings(settings);
  const undoable = undo !== null && undo.after === settings;

  const reset = async () => {
    const yes = await confirm({
      title: "Reset app settings?",
      body: `${changedNames(changed)} go back to their defaults. The settings under Agent and daemon, your layout and your sessions are not affected.`,
      confirmLabel: "Reset app settings",
      tone: "danger",
    });
    if (!yes) return;
    const after = resetSettings(settings);
    setUndo({ before: settings, after });
    onChange(after);
  };

  return (
    <>
      {confirmDialog}
      <Row label="App settings and layout" description="Kept on this computer, outside the install folder, so they survive updates and reinstalls.">
        <code className="path">{folder ?? "…"}</code>
      </Row>
      <Row label="Config file" description="Where imperium-core keeps every setting under Agent and daemon.">
        <code className="path">{userFile ?? "Connect to imperium-core to see where."}</code>
      </Row>
      <Row
        label="Reset app settings"
        description={
          changed.length === 0
            ? "Every app setting is at its default. A reset leaves the settings under Agent and daemon alone."
            : `Return the ${changed.length} changed app ${changed.length === 1 ? "setting" : "settings"} to their defaults. The settings under Agent and daemon are not affected.`
        }
      >
        <button className="danger" onClick={() => void reset()} disabled={changed.length === 0}>
          Reset…
        </button>
      </Row>
      {undoable && (
        <Notice
          tone="ok"
          action={
            <button
              onClick={() => {
                onChange(undo.before);
                setUndo(null);
              }}
            >
              Undo
            </button>
          }
        >
          App settings reset to their defaults.
        </Notice>
      )}
      <Row label="Reset layout" description="Restore the default panels (Files starts closed) and sizes.">
        <button onClick={onResetLayout}>Reset</button>
      </Row>
    </>
  );
}
