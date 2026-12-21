// The Data section: where the app keeps its files, and resetting the app's settings.

import { useEffect, useState } from "react";
import { Notice, useConfirm } from "@imperium/ui";
import { Row } from "../components/SettingsRow";
import { DEFAULT_SETTINGS, type AppSettings } from "./settings";
import { FIELDS } from "./fields";
import { storeFolder } from "../shared/store";
import { changedKeys, resetQuestion, resetSettings } from "./resetScope";

/** What a key is called in the reset question: its row's label, or its name in resetScope.ts. */
const nameOf = (key: string): string | undefined => FIELDS.find((field) => field.key === key)?.label;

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
  const changed = changedKeys(settings, DEFAULT_SETTINGS);
  const undoable = undo !== null && undo.after === settings;

  const reset = async () => {
    const yes = await confirm({
      title: "Reset app settings?",
      body: resetQuestion(changed, nameOf),
      confirmLabel: "Reset app settings",
      tone: "danger",
    });
    if (!yes) return;
    const after = resetSettings(settings, DEFAULT_SETTINGS);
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
            ? "Every app setting is at its default. A reset keeps mods you turned on or off, favourite and hidden models, and the settings under Agent and daemon."
            : `Return the ${changed.length} changed app ${changed.length === 1 ? "setting" : "settings"} to their defaults. Mods you turned on or off, favourite and hidden models, and the settings under Agent and daemon are kept.`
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
