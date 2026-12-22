// The app's dialog: a centred sheet over a dimmed workspace with an optional navigation column on the
// left and, on the right, a header with the title and a close button, an optional notice, the
// scrolling body, and an optional footer for actions. Settings, the environment window and the model
// configuration editor use it. It traps focus (Tab and Shift+Tab wrap inside), closes on Esc or a
// click on the scrim, and gives focus back to the element that opened it. Below 600 px wide it is a
// full-screen sheet (dialog.css). Rendered into the body, above the workspace's own stacking layers.
//
// One left edge: the header, the notice, the body and the footer share the gutter `--dialog-gutter`,
// so a `Field` or any other content starts at the same x as the title.

import { X, type LucideIcon } from "lucide-react";
import { useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type ReactNode, type RefObject } from "react";
import { createPortal } from "react-dom";

import { returnFocus } from "../focusHome.ts";
import { viewTransition } from "../motion.ts";
import { IconButton } from "./IconButton.tsx";
import { Tooltip } from "./Tooltip.tsx";

const FOCUSABLE = 'a[href], button, input:not([type="hidden"]), select, textarea, summary, [tabindex]:not([tabindex="-1"])';

/** What Tab can reach inside `root`: enabled and visible. */
function focusable(root: HTMLElement): HTMLElement[] {
  return [...root.querySelectorAll<HTMLElement>(FOCUSABLE)].filter(
    (element) => !element.matches(":disabled") && element.tabIndex >= 0 && element.getClientRects().length > 0,
  );
}

/** What a `Dialog` takes. */
export type DialogProps = {
  /** The dialog's accessible name ("Settings", "Models"). */
  label: string;
  /** The heading over the content: usually the selected section. */
  title: ReactNode;
  /** The navigation column: a search field and `DialogNavGroup`s. Without it the dialog is one column. */
  nav?: ReactNode;
  /** Shown between the header and the content (a restart notice, an error). */
  notice?: ReactNode;
  /** Actions under the content (Cancel, Apply, Save); none for settings that save as they change. */
  footer?: ReactNode;
  onClose: () => void;
  /** Keys the dialog handles itself (Ctrl+S); runs before Esc closes, and can prevent it. */
  onKeyDown?: (event: KeyboardEvent) => void;
  /**
   * No header, navigation column, notice or footer: the content fills the sheet and lays itself
   * out, with the close button in the top-right corner (the model browser). `title` is unused.
   */
  bare?: boolean;
  /** `alertdialog` for a question that interrupts (ConfirmDialog); `dialog` otherwise. */
  role?: "dialog" | "alertdialog";
  /** The id of the element that describes the dialog (an alert dialog's message). */
  describedBy?: string;
  /** The close button's name; "Close <label>" unless given (a question's label does not read as a name). */
  closeLabel?: string;
  /** Extra classes on the sheet, for its size. */
  className?: string;
  children: ReactNode;
};

/**
 * Esc closes the topmost dialog, after the dialog's own keys have had the event (and may have
 * prevented it). The listener is added once and always calls the latest handlers.
 */
function useDialogKeys(panel: RefObject<HTMLDivElement | null>, onKeyDown: ((event: KeyboardEvent) => void) | undefined, leave: () => void): void {
  const close = useRef(leave);
  const keys = useRef(onKeyDown);
  close.current = leave;
  keys.current = onKeyDown;
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      keys.current?.(event);
      if (event.key !== "Escape" || event.defaultPrevented) return;
      // Only the topmost dialog closes: a ConfirmDialog over Settings takes Esc for itself.
      const open = document.querySelectorAll('[aria-modal="true"]');
      if (open.length > 0 && open[open.length - 1] !== panel.current) return;
      close.current();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [panel]);
}

/** Moves focus into `root`: to its first control, else to the dialog itself. */
const enter = (root: HTMLElement): void => (focusable(root)[0] ?? root).focus();

/**
 * Focus moves into the dialog, and back to what had it when the dialog goes. When that is gone too,
 * or was the page and not a control, focus goes to the dialog still open under this one, else to
 * the window's focus home (focusHome.ts), so it is never left on the document's body.
 */
function useFocusReturn(panel: RefObject<HTMLDivElement | null>): void {
  // Read while rendering, before anything in the dialog (an autofocused field) takes focus.
  const [opener] = useState(() => (typeof document !== "undefined" && document.activeElement instanceof HTMLElement ? document.activeElement : null));
  useEffect(() => {
    const root = panel.current;
    if (root && !root.contains(document.activeElement)) enter(root);
    return () => returnFocus(opener, enter);
  }, [opener, panel]);
}

/** Keeps Tab inside the dialog: from its last control to its first, and back. */
function trapTab(event: ReactKeyboardEvent<HTMLDivElement>): void {
  const root = event.currentTarget;
  // A popover rendered into the body (a Select's list) is not inside; it handles its own Tab.
  if (event.key !== "Tab" || !root.contains(event.target as Node)) return;
  const reachable = focusable(root);
  if (reachable.length === 0) {
    event.preventDefault();
    return;
  }
  const first = reachable[0];
  const last = reachable[reachable.length - 1];
  if (event.shiftKey && (document.activeElement === first || document.activeElement === root)) {
    event.preventDefault();
    last.focus();
  } else if (!event.shiftKey && document.activeElement === last) {
    event.preventDefault();
    first.focus();
  }
}

export function Dialog({
  label,
  title,
  nav,
  notice,
  footer,
  onClose,
  onKeyDown,
  bare = false,
  role = "dialog",
  describedBy,
  closeLabel,
  className,
  children,
}: DialogProps) {
  // Esc, the close button and a click on the scrim leave through a view transition, so the dialog
  // fades out without staying mounted (motion.ts).
  const leave = () => viewTransition(onClose);
  const panel = useRef<HTMLDivElement>(null);
  useDialogKeys(panel, onKeyDown, leave);
  useFocusReturn(panel);

  const sheet = (
    <div className="settings-backdrop" onMouseDown={(event) => event.target === event.currentTarget && leave()}>
      <div
        ref={panel}
        className={`settings-window${nav && !bare ? "" : " no-nav"}${bare ? " bare" : ""}${className ? ` ${className}` : ""}`}
        role={role}
        aria-modal="true"
        aria-label={label}
        aria-describedby={describedBy}
        tabIndex={-1}
        onKeyDown={trapTab}
      >
        {bare ? (
          <>
            {children}
            <IconButton className="dialog-close-corner" icon={X} label={closeLabel ?? `Close ${label.toLowerCase()}`} tooltip="Close (Esc)" onClick={leave} />
          </>
        ) : (
          <>
        {nav && <DialogNav label={`${label} sections`}>{nav}</DialogNav>}
        <section className="settings-content">
          <header className="settings-content-header">
            <h2>{title}</h2>
            <IconButton icon={X} label={closeLabel ?? `Close ${label.toLowerCase()}`} tooltip="Close (Esc)" onClick={leave} />
          </header>
          {notice}
          <div className="settings-rows dialog-body">{children}</div>
          {footer && <footer className="settings-footer">{footer}</footer>}
        </section>
          </>
        )}
      </div>
    </div>
  );
  // Rendered into the body; on a server render (the render tests) there is no body, so in place.
  return typeof document === "undefined" ? sheet : createPortal(sheet, document.body);
}

/** The navigation column of a dialog: Dialog draws it from its `nav` prop. */
export function DialogNav({ label, children }: { label: string; children: ReactNode }) {
  return (
    <nav className="settings-nav" aria-label={label}>
      {children}
    </nav>
  );
}

/** A labelled group of navigation items. */
export function DialogNavGroup({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="settings-group">
      <span className="settings-group-label">{label}</span>
      {children}
    </div>
  );
}

/** One navigation item: an icon, its label, and optional badges under the label. Every item is one row tall (two with badges), with its icon in a fixed column. */
export function DialogNavItem({
  icon: Icon,
  active,
  dimmed = false,
  onClick,
  badges,
  title,
  children,
}: {
  icon: LucideIcon;
  active: boolean;
  /** Shown faded, such as a hidden model. */
  dimmed?: boolean;
  onClick: () => void;
  badges?: ReactNode;
  /** More about the item, shown as its tooltip. */
  title?: string;
  children: ReactNode;
}) {
  const item = (
    <button
      type="button"
      className={`settings-nav-item${active ? " active" : ""}${dimmed ? " dimmed" : ""}${badges ? " has-badges" : ""}`}
      onClick={() => viewTransition(onClick)}
      aria-current={active ? "page" : undefined}
    >
      <Icon aria-hidden="true" />
      <span className="settings-nav-item-text">
        <span className="settings-nav-item-label">{children}</span>
        {badges && <span className="settings-nav-badges">{badges}</span>}
      </span>
    </button>
  );
  return title ? <Tooltip text={title}>{item}</Tooltip> : item;
}

/** Every word of the query appears in the texts (case-insensitive): the dialogs' search fields. */
export function matches(query: string, ...texts: string[]): boolean {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const haystack = texts.join(" ").toLowerCase();
  return words.every((word) => haystack.includes(word));
}
