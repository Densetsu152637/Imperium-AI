// Moves a session to another project (a session's ⋯ menu, "Move to project…", or a project's, "Move
// the open session here"). When the project allows more than the session could do so far, nothing
// moves yet: the dialog lists what changes and asks. It stays open with the reason when the daemon
// refuses, such as while a turn runs.

import { useEffect, useRef, useState } from "react";

import type { SessionMoveResult } from "@imperium/protocol";
import { Field, Notice } from "@imperium/ui";

import { Dialog } from "../components/Dialog";
import { Select } from "../components/Select";
import type { MoveTarget } from "../sessions/moveSession";
import { message, plain } from "../shared/plainText";

export function MoveSessionDialog({
  title,
  targets,
  initial,
  onMove,
  onGone,
  onClose,
}: {
  /** The session's title, as the list shows it. */
  title: string;
  /** The projects it can go to. */
  targets: MoveTarget[];
  /** The project the move was asked for from, if any. */
  initial: string | null;
  /** Moves the session once `accepted` holds every change; rejects with why it could not. */
  onMove: (project: string, accepted: string[]) => Promise<SessionMoveResult>;
  /** Runs once the dialog is gone after a move: the row that opened it may be in another list. */
  onGone: () => void;
  onClose: () => void;
}) {
  const [target, setTarget] = useState(initial ?? targets.find((option) => !option.disabled)?.value ?? "");
  // What the project allows that the session could not do so far; null until the daemon says.
  const [widens, setWidens] = useState<string[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const moved = useRef(false);
  const gone = useRef(onGone);
  const cancel = useRef<HTMLButtonElement>(null);
  const name = plain(title).trim() || "Untitled session";
  const project = targets.find((option) => option.value === target);

  // An answer that needs reading puts the focus on Cancel, so a second Enter agrees to nothing.
  useEffect(() => {
    if (widens || error) cancel.current?.focus();
  }, [widens, error]);

  useEffect(() => {
    gone.current = onGone;
  }, [onGone]);
  // After the dialog has given the focus back, so it is seen when that went nowhere.
  useEffect(
    () => () => {
      if (moved.current) window.setTimeout(() => gone.current());
    },
    [],
  );

  const choose = (value: string) => {
    setTarget(value);
    setWidens(null);
    setError(null);
  };
  const move = async () => {
    setBusy(true);
    setError(null);
    try {
      const result = await onMove(target, widens ?? []);
      if (result.moved) {
        moved.current = true;
        onClose();
        return;
      }
      setWidens(result.widens);
    } catch (failure) {
      setError(message(failure));
    }
    setBusy(false);
  };

  return (
    <Dialog
      label="Move session"
      title={`Move “${name}”`}
      notice={error ? <Notice tone="danger">{error}</Notice> : undefined}
      onClose={() => !busy && onClose()}
      footer={
        <>
          <button ref={cancel} onClick={onClose} disabled={busy}>
            Cancel
          </button>
          <button className="primary" onClick={() => void move()} disabled={busy || !project || project.disabled}>
            {busy ? "Moving…" : widens ? "Allow and move" : "Move session"}
          </button>
        </>
      }
    >
      <Field label="Project" hint="The session keeps its conversation and works with this project's folders and permissions. What you allowed it before no longer applies.">
        <Select value={target} onChange={choose} options={targets} disabled={busy} placeholder="Choose a project" />
      </Field>
      {widens && project && (
        <Notice tone="warn" title={`In ${project.label} this session can do more than now`}>
          <ul>
            {widens.map((line) => (
              <li key={line}>{plain(line)}</li>
            ))}
          </ul>
        </Notice>
      )}
    </Dialog>
  );
}
