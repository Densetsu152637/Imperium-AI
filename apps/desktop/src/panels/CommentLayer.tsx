// Commenting on the assistant's replies, as in a review tool. Select text inside one assistant
// message and a "Comment" button appears by the selection; it opens an input anchored there
// (Enter adds the comment, Escape cancels). While a comment is being written or pending, its
// excerpt stays highlighted (the CSS Custom Highlight API, which marks the text without changing
// the page's elements). The comments themselves are listed by the composer and sent with the
// next message (sessions/comments.ts). A selection in a user message, in tool output, or across
// messages offers nothing.

import { MessageSquarePlus } from "lucide-react";
import { useEffect, useRef, useState, useSyncExternalStore, type RefObject } from "react";

import { commentableMessage, comments, isCommentable } from "../sessions/comments";
import { sequence } from "../shared/cell.ts";

/** Marks an assistant message's element: the only place a selection can be commented on. */
export const COMMENT_TARGET = "data-comment-message";

const HIGHLIGHT = "review-comment";

/** The highlighted ranges: each pending comment's excerpt, and the one being written (`DRAFT`). */
const ranges = new Map<number, { session: string; range: Range }>();
const DRAFT = -1;

const supportsHighlights = () => typeof CSS !== "undefined" && "highlights" in CSS && typeof Highlight !== "undefined";

/** Marks the ranges of `session`'s comments (other sessions' are not on screen). */
function paint(session: string): void {
  if (!supportsHighlights()) return;
  const shown = [...ranges.values()].filter((entry) => entry.session === session).map((entry) => entry.range);
  if (shown.length === 0) CSS.highlights.delete(HIGHLIGHT);
  else CSS.highlights.set(HIGHLIGHT, new Highlight(...shown));
}

/** The pending comments of a session, following the store. */
export function useSessionComments(sessionId: string) {
  return useSyncExternalStore(comments.subscribe, () => comments.get(sessionId));
}

const elementOf = (node: Node | null) => (node instanceof Element ? node : (node?.parentElement ?? null));

/** The assistant message element holding `node`, if any. */
const messageOf = (node: Node | null) => elementOf(node)?.closest(`[${COMMENT_TARGET}]`) ?? null;

/** A stable id per message element, for `commentableMessage`. */
const messageIds = new WeakMap<Element, string>();
const nextMessage = sequence();
const idOf = (element: Element | null): string | null => {
  if (!element) return null;
  let id = messageIds.get(element);
  if (id === undefined) messageIds.set(element, (id = `message-${nextMessage()}`));
  return id;
};

type Pending = { range: Range; excerpt: string };

/** Where the selection can be commented on, as a copy of its range with its text; null when nowhere. */
function commentableSelection(container: HTMLElement | null): Pending | null {
  const selection = window.getSelection();
  if (!container || !selection || selection.rangeCount === 0 || selection.isCollapsed) return null;
  const range = selection.getRangeAt(0);
  const inside = (element: Element | null) => (element && container.contains(element) ? element : null);
  // The range's text, not the selection's: WebKit's `toString` can be empty for a selection made without focus.
  const text = range.toString();
  const found = commentableMessage(
    idOf(inside(messageOf(range.startContainer))),
    idOf(inside(messageOf(range.endContainer))),
    text,
  );
  return found === null ? null : { range: range.cloneRange(), excerpt: text.trim() };
}

/** A viewport position just under the end of a range. */
function anchorOf(range: Range): { top: number; left: number } {
  const rects = range.getClientRects();
  const last = rects.length > 0 ? rects[rects.length - 1] : range.getBoundingClientRect();
  return { top: last.bottom + 6, left: Math.max(8, Math.min(last.right, window.innerWidth - 280)) };
}

export function CommentLayer({ sessionId, container }: { sessionId: string; container: RefObject<HTMLElement | null> }) {
  const [offer, setOffer] = useState<Pending | null>(null);
  const [writing, setWriting] = useState<Pending | null>(null);
  const [text, setText] = useState("");
  const [, moved] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const writingNow = useRef(false);
  writingNow.current = writing !== null;

  // Follow the selection (not while a comment is being written: the input then holds the focus).
  useEffect(() => {
    const update = () => {
      if (!writingNow.current) setOffer(commentableSelection(container.current));
    };
    document.addEventListener("selectionchange", update);
    // A selection made before this effect ran has already had its event (#853): read what is selected now.
    update();
    return () => document.removeEventListener("selectionchange", update);
  }, [container]);

  // The anchor follows its text when the conversation scrolls or the window resizes.
  useEffect(() => {
    const move = () => moved((n) => n + 1);
    window.addEventListener("scroll", move, true);
    window.addEventListener("resize", move);
    return () => {
      window.removeEventListener("scroll", move, true);
      window.removeEventListener("resize", move);
    };
  }, []);

  // A comment's highlight goes when the comment does (removed, or sent); another session's shows
  // when it is opened. A draft or button does not follow to another session.
  const pending = useSessionComments(sessionId);
  useEffect(() => {
    const live = new Set(pending.map((comment) => comment.id));
    for (const [id, entry] of ranges) if (id !== DRAFT && entry.session === sessionId && !live.has(id)) ranges.delete(id);
    paint(sessionId);
  }, [pending, sessionId]);
  useEffect(() => {
    return () => {
      ranges.delete(DRAFT);
      paint(sessionId);
      setWriting(null);
      setOffer(null);
      setText("");
    };
  }, [sessionId]);

  const cancel = () => {
    ranges.delete(DRAFT);
    paint(sessionId);
    setWriting(null);
    setOffer(null);
    setText("");
  };

  const open = () => {
    if (!offer) return;
    ranges.set(DRAFT, { session: sessionId, range: offer.range });
    paint(sessionId);
    setWriting(offer);
    setOffer(null);
    setText("");
    window.requestAnimationFrame(() => input.current?.focus());
  };

  const add = () => {
    if (!writing || !isCommentable(text)) return;
    const comment = comments.add(sessionId, writing.excerpt, text);
    ranges.delete(DRAFT);
    ranges.set(comment.id, { session: sessionId, range: writing.range });
    paint(sessionId);
    setWriting(null);
    setText("");
    window.getSelection()?.removeAllRanges();
  };

  const shown = writing ?? offer;
  if (!shown) return null;
  const at = anchorOf(shown.range);
  return writing ? (
    <form
      className="comment-popup"
      role="group"
      aria-label="Comment on selection"
      style={{ top: at.top, left: at.left }}
      onSubmit={(event) => {
        event.preventDefault();
        add();
      }}
    >
      <input
        ref={input}
        type="text"
        aria-label="Comment"
        placeholder="Comment on this…"
        value={text}
        onChange={(event) => setText(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Escape") {
            event.preventDefault();
            event.stopPropagation();
            cancel();
          }
        }}
      />
    </form>
  ) : (
    <button
      type="button"
      className="comment-button"
      style={{ top: at.top, left: at.left }}
      // Keeps the selection while the button is pressed.
      onMouseDown={(event) => event.preventDefault()}
      onClick={open}
    >
      <MessageSquarePlus aria-hidden="true" /> Comment
    </button>
  );
}
