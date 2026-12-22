// The session header's count of failed tool calls, over the agent's transcript and its subagents'.
// A denied call counts: its row carries the same failure mark.

import type { SessionState } from "@imperium/client";
import { Badge } from "@imperium/ui";

export function ToolFailureCounter({ session }: { session: Pick<SessionState, "entries" | "tasks"> }) {
  const transcripts = [session.entries, ...Object.values(session.tasks).map((task) => task.entries)];
  const failures = transcripts.flat().filter((entry) => entry.kind === "tool" && entry.ok === false).length;
  if (failures === 0) return null;
  return (
    <Badge tone="danger" title="Tool calls that failed or were denied in this session, including subagents' calls">
      {failures} failed tool {failures === 1 ? "call" : "calls"}
    </Badge>
  );
}
