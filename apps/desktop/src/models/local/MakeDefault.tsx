// A local model row's "Make default" action (LocalOverview.tsx): the button or the mark of the
// current default, and the row under a model saying why it cannot be made the default. It has its
// own file so a component test can render it (test/localMakeDefault.test.ts).

import { Check } from "lucide-react";

/**
 * The action of one row. While `reason` is set the button is `aria-disabled`, not `disabled`, so
 * it stays in the Tab order and a screen reader reads the reason (`reasonId` names the element
 * showing it; with `ownReason`, a hidden one is drawn here for a row that shows it only as a badge).
 */
export function MakeDefault({
  isDefault,
  name,
  reason,
  reasonId,
  ownReason,
  onMake,
}: {
  isDefault: boolean;
  name: string;
  reason: string | null;
  reasonId: string;
  ownReason: boolean;
  onMake: () => void;
}) {
  if (isDefault) {
    return (
      <span className="muted default-mark">
        <Check aria-hidden="true" /> Default
      </span>
    );
  }
  return (
    <>
      <button
        type="button"
        className="small"
        aria-label={`Make default: ${name}`}
        aria-disabled={reason !== null || undefined}
        aria-describedby={reason === null ? undefined : reasonId}
        onClick={() => {
          if (reason === null) onMake();
        }}
      >
        Make default
      </button>
      {reason !== null && ownReason && (
        <span id={reasonId} className="visually-hidden">
          {reason}
        </span>
      )}
    </>
  );
}

/** Why the model cannot be made the default, in words under its row. */
export function DefaultBlockedRow({ id, reason }: { id: string; reason: string }) {
  return (
    <tr role="row" className="model-note">
      <td role="cell" colSpan={6} className="muted" id={id}>
        {reason}
      </td>
    </tr>
  );
}
