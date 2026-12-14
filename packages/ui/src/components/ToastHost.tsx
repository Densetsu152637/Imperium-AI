// The one place transient messages appear: a stack of toasts in the window's corner, for a failed
// action that has no place of its own (a send refused, an export that failed, an automation that
// broke) and for a confirmation that needs no answer. Each toast is a `Notice`. A failure is
// `role="alert"` in a list of its own and stays until dismissed, as the browser alert it replaces
// did; the rest are announced by their list, a polite live region in the page before anything
// arrives, and
// leave by themselves after their time, which stops while the pointer is on one or focus is in it
// (WCAG 2.2.1). A toast may offer one action (Retry, Open settings). Text only, never markup.

import { X } from "lucide-react";
import { useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";

import { IconButton } from "./IconButton.tsx";
import { Notice, type NoticeTone } from "./Notice.tsx";

/** How long a toast stays when nothing holds it, unless it says otherwise. */
export const TOAST_SHOWN_MS = 15_000;

export type Toast = {
  id: string;
  tone?: NoticeTone;
  /** What happened, in a few words ("Could not send the message"). */
  title: string;
  /** The detail: the error's own words, or what to do next. */
  body?: string;
  /** At most one next step. */
  action?: { label: string; onSelect: () => void };
  /** How long it stays; null keeps it until dismissed. A failure (`danger`) stays unless this says otherwise. */
  durationMs?: number | null;
};

export function ToastHost({
  toasts,
  onDismiss,
  label = "Notifications",
  className,
  style,
  children,
}: {
  toasts: readonly Toast[];
  onDismiss: (id: string) => void;
  /** The region's accessible name. */
  label?: string;
  /** Extra classes for layout only. */
  className?: string;
  /** Position only (the desktop lifts the stack over its send button). */
  style?: CSSProperties;
  /** Drawn under the toasts, in the same corner (the desktop's downloads card). */
  children?: ReactNode;
}) {
  return (
    <section className={`toast-host${className ? ` ${className}` : ""}`} aria-label={label} style={style}>
      {/* Failures announce themselves (role="alert"), so they sit outside the polite region. */}
      <div className="toast-list toast-alerts">
        {toasts
          .filter((toast) => toast.tone === "danger")
          .map((toast) => (
            <ToastItem key={toast.id} toast={toast} onDismiss={onDismiss} />
          ))}
      </div>
      <div className="toast-list" aria-live="polite" aria-relevant="additions text">
        {toasts
          .filter((toast) => toast.tone !== "danger")
          .map((toast) => (
            <ToastItem key={toast.id} toast={toast} onDismiss={onDismiss} />
          ))}
      </div>
      {children}
    </section>
  );
}

function ToastItem({ toast, onDismiss }: { toast: Toast; onDismiss: (id: string) => void }) {
  const tone = toast.tone ?? "info";
  const duration = toast.durationMs === undefined ? (tone === "danger" ? null : TOAST_SHOWN_MS) : toast.durationMs;
  const [held, setHeld] = useState({ pointer: false, focus: false });
  // Time left, kept across pauses so a held toast does not start its full time again.
  const left = useRef(duration ?? 0);
  const dismiss = useRef(onDismiss);
  dismiss.current = onDismiss;
  const paused = held.pointer || held.focus;

  useEffect(() => {
    if (duration === null || paused) return;
    const started = Date.now();
    const timer = window.setTimeout(() => dismiss.current(toast.id), left.current);
    return () => {
      window.clearTimeout(timer);
      left.current = Math.max(left.current - (Date.now() - started), 0);
    };
  }, [toast.id, duration, paused]);

  return (
    <div
      className="toast"
      onPointerEnter={() => setHeld((h) => ({ ...h, pointer: true }))}
      onPointerLeave={() => setHeld((h) => ({ ...h, pointer: false }))}
      onFocus={() => setHeld((h) => ({ ...h, focus: true }))}
      onBlur={(event) => !event.currentTarget.contains(event.relatedTarget as Node | null) && setHeld((h) => ({ ...h, focus: false }))}
    >
      <Notice
        tone={tone}
        announce={tone === "danger"}
        title={toast.title}
        action={
          <>
            {toast.action && (
              <button
                type="button"
                className="ghost small"
                onClick={() => {
                  toast.action?.onSelect();
                  onDismiss(toast.id);
                }}
              >
                {toast.action.label}
              </button>
            )}
            <IconButton icon={X} label="Dismiss" size="sm" onClick={() => onDismiss(toast.id)} />
          </>
        }
      >
        {toast.body}
      </Notice>
    </div>
  );
}
