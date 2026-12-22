// Whether the open file is one the session changed (`session.review`, since the session's start),
// for the Files panel's *Changed in this session*. Asked when a file opens and when a turn ends.

import { useEffect, useState } from "react";
import type { SessionReviewResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";

import { changedFileAt, linkResolver } from "../sessions/links.ts";

async function isChanged(client: DaemonClient, sessionId: string, path: string): Promise<boolean> {
  const review = await client.call<SessionReviewResult>("session.review", { session_id: sessionId, since: null });
  const resolver = linkResolver();
  return review.available && resolver !== null && (await changedFileAt(review.files, path, resolver)) !== null;
}

/** `path` is the open file's full path; null (nothing open, or the panel closed) asks nothing. */
export function useChanged(client: DaemonClient | null, sessionId: string | null, busy: boolean, path: string | null): boolean {
  const [held, setHeld] = useState<{ sessionId: string; path: string; changed: boolean } | null>(null);
  useEffect(() => {
    if (!client || !sessionId || path === null || busy) return;
    let live = true;
    isChanged(client, sessionId, path)
      // Without a review (no checkpoints, a failed call) there is no diff to offer.
      .catch(() => false)
      .then((changed) => live && setHeld({ sessionId, path, changed }));
    return () => {
      live = false;
    };
  }, [client, sessionId, path, busy]);
  return held !== null && held.sessionId === sessionId && held.path === path && held.changed;
}
