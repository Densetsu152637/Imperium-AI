// Model configuration: llama.cpp / vLLM settings of local models and the editable settings of
// model-table rows, drawn as tables: one row per setting (its name with an (i) icon that says in
// plain words what it affects, its value, a reset), grouped (modelSettingsTable.ts holds the
// rows and their explanations). A local model's table of estimated memory (modelMemory.ts) follows
// the settings as they are edited. "Use this model" switches a model off: it is greyed out, left
// out of the pickers, routing and escalation, and cannot be the default (modelAvailability.ts).
// Edits are saved through `models.set_config`; a debounced dry run supplies the live estimate and
// the server's validation message. It uses the Settings window's shell (Dialog): the models
// are its navigation, local ones and model-table rows in two groups. The local group starts with
// the Local models page (local/LocalOverview.tsx: folders, rescan, the models with Test, Unload and
// Remove, downloads and the llama.cpp runtime), shown when the dialog opens on its local tab with no
// model chosen: the titlebar's Local models button opens it so.
// The state, selection, edits and saving are hooks in config/configState.ts and config/configSave.ts.

import type { ReactNode } from "react";
import type { LocalModelListResult } from "@imperium/protocol";
import { Dialog } from "../components/Dialog";
import { Notice } from "@imperium/ui";
import { Select } from "../components/Select";
import type { DaemonClient } from "@imperium/client";
import { useSettings } from "../settings/settings";
import "./modelConfig.css";
import { ConfigBody } from "./config/ConfigBody";
import { useSave } from "./config/configSave";
import { useAvailability, useConfigState, useEdits, usePreview, useSelection, type ModelDialogTarget } from "./config/configState";
import { ModelNav } from "./config/ModelNav";

export type { ModelDialogTarget } from "./config/configState";

/** The footer: where it was saved, the Saved note, and Close or Cancel, Apply and Save. */
function ConfigFooter({
  file,
  showFile,
  applied,
  dirty,
  disabled,
  saving,
  onClose,
  onSave,
}: {
  file: string | undefined;
  showFile: boolean;
  applied: boolean;
  dirty: boolean;
  disabled: boolean;
  saving: boolean;
  onClose: () => void;
  onSave: (close: boolean) => void;
}) {
  return (
    <>
      {showFile && <span className="muted">saved to {file}</span>}
      {applied && (
        <span className="muted" role="status">
          Saved
        </span>
      )}
      <button onClick={onClose}>{applied || !dirty ? "Close" : "Cancel"}</button>
      <button onClick={() => onSave(false)} disabled={saving || disabled || !dirty} title="Save without closing (Ctrl+S)">
        Apply
      </button>
      <button className="primary" onClick={() => onSave(true)} disabled={saving || disabled || !dirty}>
        {saving ? "Saving…" : "Save"}
      </button>
    </>
  );
}

/** The choice of a new default, shown with the switch of the default model when it is being switched off. */
function DefaultChoice({ newDefault, replacements, onChange }: { newDefault: string; replacements: string[]; onChange: (spec: string) => void }) {
  return (
    <div className="model-default-choice">
      <span>This is your default model for new sessions. Choose the one to use instead:</span>
      <Select
        aria-label="New default model"
        className="setting-select"
        value={newDefault}
        onChange={onChange}
        options={[{ value: "", label: "choose a model…" }, ...replacements.map((replacement) => ({ value: replacement, label: replacement }))]}
      />
      {replacements.length === 0 && <Notice tone="warn">No other model is on to take over.</Notice>}
    </div>
  );
}

/** The model configuration dialog. */
export function ModelConfigDialog({
  client,
  target,
  onClose,
  onSaved,
  listing,
  onRefreshLocal,
  onListing,
  onOpenBrowser,
  onLocalPage,
}: {
  client: DaemonClient | null;
  target: ModelDialogTarget;
  onClose: () => void;
  onSaved: () => void;
  /** The local models listing (`models.local`) the Local models page shows. */
  listing: LocalModelListResult | null;
  /** Reads the local models listing again. */
  onRefreshLocal: () => void;
  /** Takes the listing a rescan returned. */
  onListing?: (listing: LocalModelListResult) => void;
  /** Opens the model browser ("Find more models"). */
  onOpenBrowser?: () => void;
  /** Says whether the Local models page is the one shown (false once the dialog closes). */
  onLocalPage?: (shown: boolean) => void;
}) {
  const { modelMarks } = useSettings();
  const s = useConfigState(client, target);
  const sel = useSelection(s, target, onLocalPage);
  const avail = useAvailability(s);
  const { selectedLocalDraft } = usePreview(client, s, sel);
  const edits = useEdits(s, sel, avail);
  const save = useSave(client, s, avail, edits, { onClose, onSaved });
  const { config, error, newDefault, applied, saving } = s;
  const { selected, overview, selectedAlias, selectedLocal } = { ...s, ...sel };

  /** After the Local models page changed something (a rescan, a removal, a switch): both listings again. */
  const localChanged = () => {
    onRefreshLocal();
    s.loadConfig();
  };
  const defaultChoice = (spec: string): ReactNode =>
    avail.defaultOff === spec ? <DefaultChoice newDefault={newDefault} replacements={avail.replacements} onChange={s.setNewDefault} /> : null;

  return (
    <Dialog
      label="Models"
      title={selected ? (selectedAlias ?? selected) : overview ? "Local models" : "Models"}
      nav={<ModelNav s={s} sel={sel} off={avail.off} changed={edits.changed} modelMarks={modelMarks} />}
      footer={
        <ConfigFooter
          file={config?.file}
          showFile={!!config && !error}
          applied={applied}
          dirty={edits.dirty}
          disabled={!config}
          saving={saving}
          onClose={onClose}
          onSave={(close) => void save(close)}
        />
      }
      notice={error ? <Notice tone="danger">{error}</Notice> : undefined}
      onClose={onClose}
      onKeyDown={(event) => {
        // Ctrl+S (Cmd+S on macOS) applies without closing.
        if ((event.ctrlKey || event.metaKey) && !event.shiftKey && event.key.toLowerCase() === "s") {
          event.preventDefault();
          if (edits.dirty) void save(false);
        }
      }}
    >
      <ConfigBody
        client={client}
        s={s}
        sel={sel}
        avail={avail}
        edits={edits}
        updating={selectedLocal !== undefined && s.preview === null && selectedLocalDraft !== undefined && edits.changed(selectedLocal.id, "local")}
        defaultChoice={defaultChoice}
        listing={listing}
        localChanged={localChanged}
        onListing={onListing}
        onOpenBrowser={onOpenBrowser}
      />
    </Dialog>
  );
}
