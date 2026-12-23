// What the tools of the sessions' harnesses can do, held by the window for its approval cards: the
// Approvals panel's and a transcript's. Read as the user, since a session's packages are the
// user's own files.

import { useEffect, useMemo, useState } from "react";

import type { DaemonClient, SessionState } from "@imperium/client";
import type { HarnessesCheckResult } from "@imperium/protocol";

import { callGated } from "../daemon/userCall.ts";
import type { ApprovalItem } from "./approvals.ts";
import { effectsFor, effectsReader, toRead, type ToolEffects } from "./toolEffects.ts";

type Input = {
  client: DaemonClient | null;
  sessions: Readonly<Record<string, SessionState>>;
  selected: string | null;
  approvals: readonly ApprovalItem[];
};

/** The effects to show on a card of the session with this id; undefined when its harness has no tools to speak of. */
export function useToolEffects({ client, sessions, selected, approvals }: Input): (sessionId: string) => ToolEffects | undefined {
  const [held, setHeld] = useState<ReadonlyMap<string, ToolEffects>>(new Map());
  const read = useMemo(() => client && effectsReader((params) => callGated<HarnessesCheckResult>(client, "harnesses.check", params)), [client]);
  const wanted = toRead(sessions, selected, approvals);
  useEffect(() => {
    if (!read) return;
    let live = true;
    for (const session of wanted.sessions) {
      void read(session).then((effects) => {
        if (live && effects) setHeld((all) => (all.get(effects.key) === effects ? all : new Map(all).set(effects.key, effects)));
      });
    }
    return () => {
      live = false;
    };
    // `wanted.key` stands for the sessions and the requests waiting: a new request asks again for what could not be read.
  }, [read, wanted.key]);
  return (sessionId) => effectsFor(sessions[sessionId]?.summary, held);
}
