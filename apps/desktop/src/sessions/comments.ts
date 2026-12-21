// Comments on the assistant's replies: the pure part (see panels/CommentLayer.tsx for the UI).
//
// The user selects text inside one assistant message and adds a comment on it. Pending comments
// are kept per session, in memory only, until a message is sent; the sent message then carries
// each as a quoted excerpt followed by the comment, then what the composer held.

/** The most characters of an excerpt that are quoted; a longer one is cut and ends in an ellipsis. */
export const EXCERPT_CAP = 500;

/** One pending comment: the selected excerpt and what the user said about it. */
export type ReviewComment = { id: number; excerpt: string; text: string };

/**
 * The excerpt as a quoted block: trimmed, cut after [`EXCERPT_CAP`] characters with an
 * ellipsis added, and `> ` before every line.
 */
export function quoteExcerpt(excerpt: string): string {
  const trimmed = excerpt.replace(/\r\n?/g, "\n").trim();
  const chars = [...trimmed];
  const capped = chars.length > EXCERPT_CAP ? `${chars.slice(0, EXCERPT_CAP).join("").trimEnd()}…` : trimmed;
  return capped
    .split("\n")
    .map((line) => `> ${line}`)
    .join("\n");
}

/** The message text to send: each comment in order (quoted excerpt, then the comment), then the composer's own text. */
export function composeWithComments(comments: readonly ReviewComment[], text: string): string {
  const blocks = comments.map((comment) => `${quoteExcerpt(comment.excerpt)}\n\n${comment.text.trim()}`);
  const body = text.trim();
  if (body) blocks.push(body);
  return blocks.join("\n\n");
}

/**
 * Where a selection may be commented on: the id of the assistant message holding both ends of it,
 * or null when the ends are in different messages, or either is outside an assistant message (a
 * user message, tool output), or nothing but whitespace is selected.
 */
export function commentableMessage(startMessage: string | null, endMessage: string | null, selected: string): string | null {
  if (startMessage === null || startMessage !== endMessage) return null;
  return selected.trim() === "" ? null : startMessage;
}

/** What a comment's input accepts: not blank. */
export const isCommentable = (text: string) => text.trim().length > 0;

const NONE: readonly ReviewComment[] = Object.freeze([]);

/** The pending comments of every session, in memory (not kept across a restart). */
export type CommentStore = {
  /** A session's pending comments in order; the same array until they change. */
  get(sessionId: string): readonly ReviewComment[];
  /** Adds a comment at the end of the session's list; returns it. */
  add(sessionId: string, excerpt: string, text: string): ReviewComment;
  remove(sessionId: string, id: number): void;
  /** Drops the given comments (the ones a successful send carried), leaving any added since. */
  drop(sessionId: string, ids: readonly number[]): void;
  /** Calls `listener` after every change; returns the way to stop. */
  subscribe(listener: () => void): () => void;
};

export function createCommentStore(): CommentStore {
  const lists = new Map<string, readonly ReviewComment[]>();
  const listeners = new Set<() => void>();
  let nextId = 1;
  const set = (sessionId: string, next: readonly ReviewComment[]) => {
    if (next.length === 0) lists.delete(sessionId);
    else lists.set(sessionId, next);
    for (const listener of [...listeners]) listener();
  };
  return {
    get: (sessionId) => lists.get(sessionId) ?? NONE,
    add(sessionId, excerpt, text) {
      const comment = { id: nextId++, excerpt, text: text.trim() };
      set(sessionId, [...(lists.get(sessionId) ?? NONE), comment]);
      return comment;
    },
    remove(sessionId, id) {
      const list = lists.get(sessionId);
      if (list?.some((comment) => comment.id === id)) set(sessionId, list.filter((comment) => comment.id !== id));
    },
    drop(sessionId, ids) {
      const list = lists.get(sessionId);
      if (list?.some((comment) => ids.includes(comment.id))) set(sessionId, list.filter((comment) => !ids.includes(comment.id)));
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },
  };
}

/** The app's store: one list per session. */
export const comments = createCommentStore();
