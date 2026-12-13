// Failure toasts in the corner of the window: a daemon-side GitHub automation failure the user
// would otherwise only find in logs. Text only, never markup.

import { useEffect, useState, type ReactNode } from "react";
import { X } from "lucide-react";

import { IconButton } from "../components/IconButton";
import { Notice } from "../components/Notice";
import { cornerBottom } from "../models/downloads/trayRows";
import type { FailureToast } from "./failureNotices";

const SHOWN_MS = 15_000;

/**
 * The corner stack: failure toasts, then `children` (the model downloads card) at the bottom. It
 * sits just above the composer's send button when that would be under it (`cornerBottom`).
 */
export function FailureToasts({ toasts, onDismiss, children }: { toasts: FailureToast[]; onDismiss: (id: string) => void; children?: ReactNode }) {
  const bottom = useCornerBottom();
  return (
    <div className="failure-toasts" style={bottom === null ? undefined : { bottom }}>
      <div className="failure-toasts-list" aria-live="polite">
        {toasts.map((toast) => (
          <Toast key={toast.id} toast={toast} onDismiss={onDismiss} />
        ))}
      </div>
      {children}
    </div>
  );
}

/** Where the corner stack's bottom edge goes, in px; null for the stylesheet's own. */
function useCornerBottom(): number | null {
  const [bottom, setBottom] = useState<number | null>(null);
  useEffect(() => {
    const measure = () => {
      const send = document.querySelector("form.composer button.send")?.getBoundingClientRect() ?? null;
      const stack = document.querySelector(".failure-toasts");
      const margin = stack ? Number.parseFloat(getComputedStyle(stack).right) || 16 : 16;
      const width = stack?.getBoundingClientRect().width ?? 380;
      const next = cornerBottom(send, { width: window.innerWidth, height: window.innerHeight }, width, margin);
      setBottom(next === margin ? null : next);
    };
    measure();
    // The composer grows and moves with the layout: measured on resizes and every so often.
    window.addEventListener("resize", measure);
    const timer = window.setInterval(measure, 1_000);
    return () => {
      window.removeEventListener("resize", measure);
      window.clearInterval(timer);
    };
  }, []);
  return bottom;
}

function Toast({ toast, onDismiss }: { toast: FailureToast; onDismiss: (id: string) => void }) {
  useEffect(() => {
    const timer = window.setTimeout(() => onDismiss(toast.id), SHOWN_MS);
    return () => window.clearTimeout(timer);
  }, [toast.id, onDismiss]);
  return (
    <Notice
      tone="danger"
      title={toast.title}
      action={
        <IconButton icon={X} label="Dismiss" size="sm" onClick={() => onDismiss(toast.id)} />
      }
    >
      {toast.body}
    </Notice>
  );
}
