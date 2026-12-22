// Where keyboard focus goes when it would otherwise be nowhere. A dialog gives focus back to the
// element that opened it (components/Dialog.tsx); when that element is gone (the palette's search
// box opened Settings; the command it ran replaced the view the opener was in) or was never a
// control (the page itself, which takes focus at launch), focus would fall to the document's body,
// where nothing shows it and the next Tab starts from the top of the window. A window marks one
// element as its focus home (`FOCUS_HOME`, the main window's session pane); focus goes there
// instead, and the pane shows the focus ring when the keyboard brought it there. The choice is the
// pure `chooseReturn`; the rest of this file applies it to the document.

/** The attribute a window puts on the one element that takes focus when nothing else can. */
export const FOCUS_HOME = "data-focus-home";

/** As much of an element as the choice reads. */
export type FocusNode = { isConnected: boolean; contains(other: never): boolean };

/** What a closing dialog finds: all are null when absent. */
export type FocusScene<T extends FocusNode> = {
  /** What had focus when the dialog opened. */
  opener: T | null;
  /** What has focus now, the dialog's own content already removed. */
  active: T | null;
  /** The document's body and root element: focus on either is focus on nothing. */
  page: readonly (T | null)[];
  /** The window's focus home, when it has one that is drawn. */
  home: T | null;
  /** The topmost dialog still open. */
  modal: T | null;
};

/** Where focus goes when a dialog closes. `keep`: something has taken it already; `none`: nowhere to send it. */
export type FocusReturn = "opener" | "keep" | "modal" | "home" | "none";

const contains = <T extends FocusNode>(outer: T, inner: T): boolean => outer.contains(inner as never);

/** Whether `node` is a control focus can go back to, not the page or a container round the focus home. */
function isControl<T extends FocusNode>(node: T | null, { page, home }: Pick<FocusScene<T>, "page" | "home">): node is T {
  if (!node || !node.isConnected || page.includes(node)) return false;
  return !home || node === home || !contains(node, home);
}

/**
 * Where focus goes when a dialog closes: back to its opener while that is still a control in the
 * document; else it stays with whatever took it since (the next dialog's own field); else to the
 * dialog under the closed one, so focus never leaves a modal that is still open; else to the
 * window's focus home. Without a home the opener keeps it if it is at least in the document.
 */
export function chooseReturn<T extends FocusNode>(scene: FocusScene<T>): FocusReturn {
  const { opener, active, home, modal } = scene;
  if (isControl(opener, scene) && (!modal || contains(modal, opener))) return "opener";
  if (isControl(active, scene) && (!modal || contains(modal, active))) return "keep";
  if (modal) return "modal";
  if (home) return "home";
  return opener?.isConnected ? "opener" : "none";
}

/** The topmost open dialog, or null. */
function topModal(): HTMLElement | null {
  const open = document.querySelectorAll<HTMLElement>('[aria-modal="true"]');
  return open.length > 0 ? open[open.length - 1]! : null;
}

/** The window's focus home, when it is drawn (a folded or closed pane is not). */
function focusHomeElement(): HTMLElement | null {
  const home = document.querySelector<HTMLElement>(`[${FOCUS_HOME}]`);
  return home && home.getClientRects().length > 0 ? home : null;
}

/** Whether focus is on nothing: no element, the body, the root element, or a container round the focus home (the app's root). */
function focusOnPage(home: HTMLElement | null): boolean {
  const active = document.activeElement;
  if (!active || active === document.body || active === document.documentElement) return true;
  return !!home && active !== home && active.contains(home);
}

/**
 * Moves focus to `target`. The focus home is a pane, not a control: it can take focus only while
 * it holds it (the attribute goes again when focus leaves), so a click inside it focuses what it
 * always did and the pane never shows a ring for a click.
 */
function sendFocus(target: HTMLElement): void {
  if (target.hasAttribute(FOCUS_HOME) && !target.hasAttribute("tabindex")) {
    target.setAttribute("tabindex", "-1");
    const release = (): void => {
      // The window lost focus, not the pane: it is still the document's focused element.
      if (document.activeElement === target) return;
      target.removeAttribute("tabindex");
      target.removeEventListener("blur", release);
    };
    target.addEventListener("blur", release);
  }
  target.focus({ preventScroll: target.hasAttribute(FOCUS_HOME) });
}

/**
 * Gives focus back when a dialog closes (see `chooseReturn`). `enter` moves focus into the dialog
 * that is still open under it: to that dialog's first control, as when it opened.
 */
export function returnFocus(opener: HTMLElement | null, enter: (modal: HTMLElement) => void): void {
  const active = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  const home = focusHomeElement();
  const modal = topModal();
  const choice = chooseReturn<HTMLElement>({ opener, active, page: [document.body, document.documentElement], home, modal });
  if (choice === "opener" && opener) sendFocus(opener);
  else if (choice === "modal" && modal) enter(modal);
  else if (choice === "home" && home) sendFocus(home);
}

/** How many frames `focusHomeWhenLost` watches: about a second, enough for a view transition's update and the view it draws. */
const WATCH_FRAMES = 60;

/** One frame of `focusHomeWhenLost`. */
function watchFocus(frames: number): void {
  const home = focusHomeElement();
  // A dialog that is open takes and keeps focus itself.
  if (home && !topModal() && focusOnPage(home)) sendFocus(home);
  if (frames > 0) requestAnimationFrame(() => watchFocus(frames - 1));
}

/**
 * Watches, from the next frame, for focus being lost to a change of view and sends it to the focus
 * home. For an action that may remove the element holding focus after focus has returned to it
 * (the palette's command switches session through a view transition, which redraws the session's
 * column a frame or two after the palette has closed). It only acts while focus is on nothing and
 * no dialog is open, and stops when the frames run out.
 */
export function focusHomeWhenLost(frames = WATCH_FRAMES): void {
  if (typeof document === "undefined" || typeof requestAnimationFrame !== "function") return;
  requestAnimationFrame(() => watchFocus(frames));
}
