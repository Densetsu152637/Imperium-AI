// The desktop's toasts: the shared ToastHost in the window's bottom-right corner, with the model
// downloads card under them, lifted over the composer's send button when it would cover it. It
// shows the daemon's GitHub automation failures (failureNotices.ts) and every failed action the app
// reports (app/useFailures.ts `report`), in place of the browser's alert. Text only, never markup.

import { useEffect, useState, type ReactNode } from "react";

import { ToastHost, type Toast } from "@imperium/ui";
import { cornerBottom } from "../models/downloads/trayRows";

/**
 * The corner stack: toasts, then `children` (the model downloads card) at the bottom. It sits just
 * above the composer's send button when that would be under it (`cornerBottom`).
 */
export function FailureToasts({ toasts, onDismiss, children }: { toasts: readonly Toast[]; onDismiss: (id: string) => void; children?: ReactNode }) {
  const bottom = useCornerBottom();
  return (
    <ToastHost toasts={toasts} onDismiss={onDismiss} style={bottom === null ? undefined : { bottom }}>
      {children}
    </ToastHost>
  );
}

/** Where the corner stack's bottom edge goes, in px; null for the stylesheet's own. */
function useCornerBottom(): number | null {
  const [bottom, setBottom] = useState<number | null>(null);
  useEffect(() => {
    const measure = () => {
      const send = document.querySelector("form.composer button.send")?.getBoundingClientRect() ?? null;
      const stack = document.querySelector(".toast-host");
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
