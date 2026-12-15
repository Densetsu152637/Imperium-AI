// A question that must be answered before an action goes on (rotate a token, save a transcript
// that holds secrets, spend past a budget), in place of the browser's `window.confirm`. It is the
// shared `Dialog` with the WAI-ARIA alert dialog pattern: `role="alertdialog"`, named by its title
// and described by its message; focus starts on Cancel, the least destructive choice; Esc and a
// press on the scrim cancel; focus returns to the opener. The confirm button names the outcome
// ("Rotate token"), never "OK".

import { useCallback, useId, useRef, useState, type ReactNode } from "react";

import { Dialog } from "./Dialog.tsx";

export type ConfirmOptions = {
  /** The question as a short title ("Rotate the API token?"). */
  title: string;
  /** What happens if the user goes on, in a sentence or two. */
  body?: ReactNode;
  /** The verb for going on ("Rotate token", "Save anyway"). */
  confirmLabel: string;
  /** The verb for not going on; "Cancel" unless something clearer fits ("Don't send"). */
  cancelLabel?: string;
  /** `danger` for an action that destroys or exposes something: the confirm button is a danger button. */
  tone?: "default" | "danger";
};

export function ConfirmDialog({
  title,
  body,
  confirmLabel,
  cancelLabel = "Cancel",
  tone = "default",
  onConfirm,
  onCancel,
}: ConfirmOptions & { onConfirm: () => void; onCancel: () => void }) {
  const messageId = useId();
  return (
    <Dialog
      label={title}
      title={title}
      role="alertdialog"
      describedBy={body ? messageId : undefined}
      className="confirm-dialog"
      closeLabel="Close the question"
      onClose={onCancel}
      footer={
        <>
          <button type="button" className="ghost" onClick={onCancel} autoFocus>
            {cancelLabel}
          </button>
          <button type="button" className={tone === "danger" ? "danger" : "primary"} onClick={onConfirm}>
            {confirmLabel}
          </button>
        </>
      }
    >
      {body && (
        <div id={messageId} className="confirm-dialog-body">
          {body}
        </div>
      )}
    </Dialog>
  );
}

/**
 * A promise-shaped confirm for event handlers: `const [dialog, confirm] = useConfirm()`, render
 * `dialog`, then `if (await confirm({ … })) go()`. Asking again while one is open answers the
 * open one "no" first, so a promise is never left waiting.
 */
export function useConfirm(): [ReactNode, (options: ConfirmOptions) => Promise<boolean>] {
  const [asking, setAsking] = useState<ConfirmOptions | null>(null);
  const resolver = useRef<((answer: boolean) => void) | null>(null);

  const settle = useCallback((answer: boolean) => {
    resolver.current?.(answer);
    resolver.current = null;
    setAsking(null);
  }, []);

  const confirm = useCallback((options: ConfirmOptions) => {
    resolver.current?.(false);
    setAsking(options);
    return new Promise<boolean>((resolve) => {
      resolver.current = resolve;
    });
  }, []);

  const dialog = asking ? <ConfirmDialog {...asking} onConfirm={() => settle(true)} onCancel={() => settle(false)} /> : null;
  return [dialog, confirm];
}
