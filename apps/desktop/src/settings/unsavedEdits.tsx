// Unsaved edits in the Settings window. A pane that edits a draft before saving it (Permissions,
// Budgets, the API port) reports its draft here while it differs from what is saved. Settings then
// keeps that pane mounted when another is chosen, marks it in the sidebar, and asks before closing:
// save, discard, or keep editing, as the environment window does.

import { createContext, useCallback, useContext, useEffect, useRef, useState } from "react";

import { Notice } from "@imperium/ui";

import { closeAction } from "../environments/environmentSections";
import { saveAll, withEdit, pendingNames, type PendingEdit, type PendingEdits } from "./pendingEdits";

export type { PendingEdit, PendingEdits };

/** Reports `edit` for `pane`, or `null` once nothing there is unsaved. */
export type ReportEdit = (pane: string, edit: PendingEdit | null) => void;

/** What a pane uses to report; outside Settings, nothing listens. */
export const UnsavedEditsContext = createContext<ReportEdit>(() => undefined);

/** The panes that edit a draft, kept mounted once opened so the draft lasts a change of pane. */
export const DRAFT_PANES: ReadonlySet<string> = new Set(["permissions", "budgets", "api"]);

/**
 * Reports the pane's draft while `dirty`; withdraws it when clean or unmounted. `save` may change
 * on every render: the reported save always calls the latest.
 */
export function useUnsavedEdit(pane: string, label: string, dirty: boolean, save: () => Promise<boolean>): void {
  const report = useContext(UnsavedEditsContext);
  const latest = useRef(save);
  latest.current = save;
  useEffect(() => {
    report(pane, dirty ? { label, save: () => latest.current() } : null);
    return () => report(pane, null);
  }, [report, pane, label, dirty]);
}

/**
 * The Settings window's side of the guard: the drafts reported, the draft panes opened so far,
 * and what Esc, the close button and the scrim do. `onClose` closes Settings; `onShow` opens a
 * pane (one whose save failed, which shows why).
 */
export function useSettingsGuard(section: string, onClose: () => void, onShow: (pane: string) => void) {
  const [edits, setEdits] = useState<PendingEdits>({});
  const [asking, setAsking] = useState(false);
  const [saving, setSaving] = useState(false);
  const [visited, setVisited] = useState<ReadonlySet<string>>(() => new Set());
  const report = useCallback<ReportEdit>((pane, edit) => setEdits((current) => withEdit(current, pane, edit)), []);
  useEffect(() => {
    if (DRAFT_PANES.has(section)) setVisited((current) => (current.has(section) ? current : new Set([...current, section])));
  }, [section]);
  const dirty = Object.keys(edits).length > 0;
  useEffect(() => {
    if (!dirty) setAsking(false);
  }, [dirty]);

  /** With unsaved drafts, ask first; Esc while asking keeps editing; a second click closes. */
  const requestClose = (fromKey = false) => {
    const action = closeAction(dirty, asking, fromKey);
    if (action === "confirm") setAsking(true);
    else if (action === "dismiss") setAsking(false);
    else onClose();
  };
  const saveAndClose = async () => {
    setSaving(true);
    const failed = await saveAll(edits);
    setSaving(false);
    if (failed.length === 0) return onClose();
    setAsking(false);
    onShow(failed[0]);
  };
  /** Esc over Settings, when it is the topmost dialog (a question over it takes Esc for itself). */
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key !== "Escape" || event.defaultPrevented || !dirty) return;
    const open = document.querySelectorAll('[aria-modal="true"]');
    if (open[open.length - 1]?.getAttribute("aria-label") !== "Settings") return;
    event.preventDefault();
    if (!event.repeat) requestClose(true);
  };
  return { edits, visited, asking, saving, report, requestClose, saveAndClose, onKeyDown, keepEditing: () => setAsking(false) };
}

/** The question asked before closing Settings with unsaved drafts. */
export function UnsavedEditsQuestion({
  edits,
  busy,
  onKeep,
  onDiscard,
  onSave,
}: {
  edits: PendingEdits;
  busy: boolean;
  onKeep: () => void;
  onDiscard: () => void;
  onSave: () => void;
}) {
  const names = pendingNames(edits);
  return (
    <div role="alertdialog" aria-label="Save changes?" className="settings-unsaved">
      <Notice
        tone="warn"
        title="Save changes?"
        action={
          <span className="settings-unsaved-actions">
            <button type="button" onClick={onKeep} disabled={busy} autoFocus>
              Keep editing
            </button>
            <button type="button" className="danger" onClick={onDiscard} disabled={busy}>
              Discard
            </button>
            <button type="button" className="primary" onClick={onSave} disabled={busy}>
              Save and close
            </button>
          </span>
        }
      >
        {`${names} ${Object.keys(edits).length > 1 ? "have" : "has"} changes that are not saved.`}
      </Notice>
    </div>
  );
}
