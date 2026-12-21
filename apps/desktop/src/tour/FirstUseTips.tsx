// Contextual first-use tips (tips.ts): a small, non-modal note that appears the first time a
// feature is on screen. It never takes focus or blocks input, is announced politely to screen
// readers, can be dismissed with its button or Esc (when focus is in the tip or on nothing), and
// is shown once per feature: it is recorded as seen as soon as it appears. It steps aside while a
// dialog is open, and the tour hides tips while it runs (app/view/Dialogs.tsx mounts this only when it is not).

import { X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";

import type { AppSettings, ChangeSettings } from "../settings/settings";
import { dueTip, escDismisses, FIRST_USE_TIPS, recordTip, seenTips, type Tip } from "./tips";
import { anyModalOpen } from "./tourSteps";

/** How long a feature is on screen before its tip shows, so a panel that flashes past gets none. */
const SETTLE_MS = 1500;

const visible = (selector: string): boolean => {
  try {
    const element = document.querySelector<HTMLElement>(selector);
    return !!element && element.getClientRects().length > 0;
  } catch {
    return false;
  }
};

export function FirstUseTips({ settings, changeSettings }: { settings: AppSettings; changeSettings: ChangeSettings }) {
  const [tip, setTip] = useState<Tip | null>(null);
  // A dialog is open: the tip is hidden (not dropped) until it closes.
  const [covered, setCovered] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const seen = seenTips(settings);
  const seenRef = useRef(seen);
  seenRef.current = seen;
  const showing = useRef<Tip | null>(null);
  showing.current = tip;

  useEffect(() => {
    let pendingId = "";
    let timer = 0;
    const check = () => {
      setCovered(anyModalOpen());
      if (showing.current) return;
      const due = dueTip(FIRST_USE_TIPS, seenRef.current, visible, anyModalOpen());
      if (!due) {
        pendingId = "";
        window.clearTimeout(timer);
        return;
      }
      if (due.id === pendingId) return;
      pendingId = due.id;
      window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        pendingId = "";
        // Still due after settling: show it and remember it was shown.
        const still = dueTip(FIRST_USE_TIPS, seenRef.current, visible, anyModalOpen());
        if (!still || showing.current) return;
        setTip(still);
        changeSettings((current) => recordTip(current, still.id));
      }, SETTLE_MS);
    };
    const observer = new MutationObserver(check);
    observer.observe(document.body, { childList: true, subtree: true });
    const poll = window.setInterval(check, 1000);
    check();
    return () => {
      observer.disconnect();
      window.clearInterval(poll);
      window.clearTimeout(timer);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (!tip) return;
    const onKey = (event: KeyboardEvent) => {
      const active = document.activeElement;
      const focus = { inTip: !!active && !!box.current?.contains(active), onBody: !active || active === document.body };
      if (escDismisses(event, focus) && !anyModalOpen()) {
        // Consumed, so the app's own Esc handling does not also act on it.
        event.preventDefault();
        event.stopPropagation();
        setTip(null);
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [tip]);

  if (!tip) return null;
  return createPortal(
    <div className="first-use-tip card" role="status" aria-live="polite" ref={box} hidden={covered}>
      <div className="first-use-tip-head">
        <strong>{tip.title}</strong>
        <button className="first-use-tip-close" aria-label={`Dismiss tip: ${tip.title}`} onClick={() => setTip(null)}>
          <X aria-hidden="true" size={14} />
        </button>
      </div>
      <p>{tip.body}</p>
      <span className="first-use-tip-hint">Esc dismisses this tip</span>
    </div>,
    document.body,
  );
}
