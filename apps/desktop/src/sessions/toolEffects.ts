// What the tools a session's harness declares can do, for its approval cards. A Ratio tool hides
// the calls it makes behind one name, so a card shows them before the user answers. They come from
// `harnesses.check`, and are held under the harness's closure hash (the package with everything it
// imports) and the session's permission mode: when either changes, what was read before is not
// shown. Run its tests with `pnpm test`.

import { ROOT, type SessionState } from "@imperium/client";
import type { HarnessesCheckParams, HarnessesCheckResult, HarnessInfo, HarnessTool, SessionSummary } from "@imperium/protocol";

import { waitingApprovals, type ApprovalItem } from "./approvals.ts";

/** What the calls a harness makes may do without asking: the session's permission mode. */
type Authority = SessionSummary["permission_mode"];

/** What is known of a harness's tools; `key` names the closure and the authority it holds for. */
export type ToolEffects = { key: string; authority: Authority } & (
  | { kind: "known"; tools: readonly HarnessTool[] }
  /** Said on the card: an unread harness is never shown as one that can do nothing. */
  | { kind: "unknown"; reason: string }
);

type HarnessSession = Pick<SessionSummary, "session_id" | "harness" | "permission_mode">;

/** The closure hash and the authority, as one key. */
export const effectsKey = (harness: HarnessInfo, authority: Authority): string => `${harness.closure_hash ?? `${harness.name} without a hash`}:${authority ?? "no mode"}`;

/** What `result` says of the tools of `harness`, when it is about the very closure the session runs. */
export function toolEffects(harness: HarnessInfo, authority: Authority, result: HarnessesCheckResult): ToolEffects {
  const held = { key: effectsKey(harness, authority), authority };
  const unknown = (reason: string): ToolEffects => ({ ...held, kind: "unknown", reason });
  if (!result.ok || !result.harness) return unknown(`${harness.name} could not be read`);
  if (!harness.closure_hash || result.harness.closure_hash !== harness.closure_hash) return unknown(`${harness.name} changed since this session started`);
  // A daemon that predates Ratio tools reports none of them, and runs none.
  return { ...held, kind: "known", tools: result.tools ?? [] };
}

/**
 * Reads the effects of a session's harness, once per closure and authority; null for the native
 * loop, which declares no tools. An answer that says nothing of the closure is asked for again.
 */
export function effectsReader(check: (params: HarnessesCheckParams) => Promise<HarnessesCheckResult>): (session: HarnessSession) => Promise<ToolEffects | null> {
  const read = new Map<string, Promise<ToolEffects>>();
  return ({ session_id, harness, permission_mode }) => {
    if (!harness || harness.name === "native") return Promise.resolve(null);
    const key = effectsKey(harness, permission_mode);
    const before = read.get(key);
    if (before) return before;
    const asked = check({ harness: harness.name, test: false, session_id }).then(
      (result) => toolEffects(harness, permission_mode, result),
      (): ToolEffects => ({ key, authority: permission_mode, kind: "unknown", reason: `${harness.name} could not be checked` }),
    );
    read.set(key, asked);
    void asked.then((effects) => effects.kind === "unknown" && read.delete(key));
    return asked;
  };
}

/**
 * What a card of the main agent of `session` shows, from the effects read so far. Undefined for the native loop;
 * a session or a harness nothing is known of yet is said to be unknown, never left out.
 */
export function effectsFor(session: HarnessSession | undefined, held: ReadonlyMap<string, ToolEffects>): ToolEffects | undefined {
  if (!session) return { key: "no session", authority: undefined, kind: "unknown", reason: "its session is not listed in this window" };
  const { harness, permission_mode: authority } = session;
  if (!harness || harness.name === "native") return undefined;
  const key = effectsKey(harness, authority);
  return held.get(key) ?? { key, authority, kind: "unknown", reason: `${harness.name} is still being checked` };
}

/**
 * What a card of the agent `agentId` shows, where `main` is what one of its session's main agent
 * does. A subagent can run a harness of its own, whose tools are not read: `main` says nothing of
 * it, not even that it declares none. A request that does not name its agent may be a subagent's.
 */
export const agentEffects = (agentId: string | undefined, main: ToolEffects | undefined): ToolEffects | undefined =>
  agentId === ROOT ? main : { key: "subagent", authority: undefined, kind: "unknown", reason: "a subagent can run a harness of its own" };

/** What the card of `approval` shows, with `effectsOf` for a session's main agent; undefined for a request of no session. */
export const approvalEffects = ({ session_id, agent_id }: ApprovalItem, effectsOf: (sessionId: string) => ToolEffects | undefined): ToolEffects | undefined =>
  session_id === undefined ? undefined : agentEffects(agent_id, effectsOf(session_id));

/**
 * The sessions whose cards may need effects: the open one, and each a waiting approval is of.
 * `key` changes when one of them, its harness or authority, or the requests waiting change.
 */
export function toRead(
  sessions: Readonly<Record<string, Pick<SessionState, "summary" | "entries">>>,
  selected: string | null,
  approvals: readonly ApprovalItem[],
): { sessions: HarnessSession[]; key: string } {
  const waiting = waitingApprovals(approvals).filter((approval) => approval.session_id !== undefined);
  const ids = new Set([selected, ...waiting.map((approval) => approval.session_id)]);
  const wanted = [...ids].flatMap((id) => (id && sessions[id] ? [sessions[id]] : []));
  const parts = wanted.map(({ summary, entries }) => [
    summary.session_id,
    summary.harness ? effectsKey(summary.harness, summary.permission_mode) : null,
    entries.flatMap((entry) => (entry.kind === "permission" && !entry.answered ? [entry.requestId] : [])),
  ]);
  return { sessions: wanted.map(({ summary }) => summary), key: JSON.stringify([parts, waiting.map(({ id }) => id)]) };
}

/** The effects that run a tool chosen at run time, which say nothing of which one: any of the frame's. */
const ANY_TOOL: ReadonlySet<string> = new Set(["model.loop", "tools.call_tool", "tools.mcp_call", "tools.dispatch", "tools.dispatch_all"]);

const AREAS: readonly (readonly [prefix: string, words: string])[] = [
  ["model.", "call models"],
  ["agents.", "start other agents"],
  ["memory.", "use your memory"],
  ["commitments.", "change commitments"],
  ["session.", "act on the session"],
  ["context.", "read and change the conversation"],
];

/** What a tool can do, in words: the areas its effects are in, and the engine's tools it names. */
export function effectWords({ effects, named_tools }: HarnessTool): string[] {
  const typed = effects.filter((effect) => effect.startsWith("tools.") && effect !== "tools.refuse" && !ANY_TOOL.has(effect)).map((effect) => effect.slice("tools.".length));
  const named = [...new Set([...named_tools, ...typed])].sort();
  // A tool picked at run time is not named, so the list is never given as complete.
  const open = effects.some((effect) => ANY_TOOL.has(effect));
  const runs = named.length > 0 ? [`run ${named.join(", ")}${open ? " and any other tool the session allows" : ""}`] : open ? ["run any tool the session allows"] : [];
  const areas = AREAS.filter(([prefix]) => effects.some((effect) => effect.startsWith(prefix))).map(([, words]) => words);
  const known = ["tools.", ...AREAS.map(([prefix]) => prefix)];
  return [...runs, ...areas, ...effects.filter((effect) => !known.some((prefix) => effect.startsWith(prefix)))];
}
