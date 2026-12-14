// An explanation one press away: a small ⓘ button that opens a floating note beside it, for text
// that used to live only in a native `title` (what a badge means, why a limit applies). It is a
// WAI-ARIA disclosure: the button says `aria-expanded` and points at the note with `aria-controls`;
// the note is a non-modal dialog named after the button, which takes focus when it opens so a
// screen reader reads it. It stays until dismissed: Esc or Tab (focus returns to the button, so a
// dialog's focus trap holds), the button again, or a press outside it.

import { Info } from "lucide-react";
import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";

import { placeTooltip } from "../floating.ts";
import { IconButton } from "./IconButton.tsx";

export function InfoTip({
  label,
  children,
  className,
}: {
  /** The button's accessible name and the note's ("About the capped badge"). */
  label: string;
  /** The explanation: short text, at most a sentence or two and a link. */
  children: ReactNode;
  /** Extra classes on the button, for layout only. */
  className?: string;
}) {
  const id = useId();
  const [open, setOpen] = useState(false);
  const [position, setPosition] = useState<{ left: number; top: number } | null>(null);
  const button = useRef<HTMLButtonElement>(null);
  const note = useRef<HTMLDivElement>(null);

  const close = useCallback((refocus: boolean) => {
    setOpen(false);
    setPosition(null);
    if (refocus) button.current?.focus();
  }, []);

  const place = useCallback(() => {
    const target = button.current;
    const box = note.current;
    if (!target || !box) return;
    const placed = placeTooltip(target.getBoundingClientRect(), box.getBoundingClientRect(), { width: window.innerWidth, height: window.innerHeight });
    setPosition({ left: placed.left, top: placed.top });
  }, []);

  // Measure once it is in the document, then place it and move focus into it.
  useLayoutEffect(() => {
    if (!open) return;
    place();
    note.current?.focus();
  }, [open, place]);

  useEffect(() => {
    if (!open) return;
    const onPointer = (event: PointerEvent) => {
      const target = event.target as Node;
      if (!note.current?.contains(target) && !button.current?.contains(target)) close(false);
    };
    document.addEventListener("pointerdown", onPointer, true);
    window.addEventListener("resize", place);
    window.addEventListener("scroll", place, true);
    return () => {
      document.removeEventListener("pointerdown", onPointer, true);
      window.removeEventListener("resize", place);
      window.removeEventListener("scroll", place, true);
    };
  }, [open, place, close]);

  return (
    <>
      <IconButton
        ref={button}
        icon={Info}
        label={label}
        size="sm"
        className={`info-tip-button${className ? ` ${className}` : ""}`}
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        onClick={() => (open ? close(false) : setOpen(true))}
      />
      {open &&
        createPortal(
          <div
            ref={note}
            id={id}
            role="dialog"
            aria-label={label}
            tabIndex={-1}
            className="info-tip"
            style={position ?? { left: 0, top: 0, visibility: "hidden" }}
            onKeyDown={(event) => {
              // The note sits at the end of the body: Tab out of it would leave a modal dialog the
              // tip is in, so Tab closes it and focus goes back to its button.
              if (event.key === "Tab") {
                event.preventDefault();
                close(true);
                return;
              }
              if (event.key !== "Escape") return;
              // Handled here, so a dialog the tip sits in stays open.
              event.stopPropagation();
              event.nativeEvent.stopImmediatePropagation();
              close(true);
            }}
            onBlur={(event) => {
              const next = event.relatedTarget as Node | null;
              if (next && !note.current?.contains(next) && next !== button.current) close(false);
            }}
          >
            {children}
          </div>,
          document.body,
        )}
    </>
  );
}
