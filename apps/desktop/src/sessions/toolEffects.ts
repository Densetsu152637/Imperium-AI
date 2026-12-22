// What the tools a session's harness declares can do, for its approval cards. A Ratio tool hides
// the calls it makes behind one name, so a card shows them before the user answers. They come from
// `harnesses.check`, and are held under the harness's closure hash (the package with everything it
// imports) and the session's permission mode: when either changes, what was read before is not
// shown. Run its tests with `pnpm test`.

import type { HarnessesCheckParams, HarnessesCheckResult, HarnessInfo, HarnessTool, SessionSummary } from "@imperium/protocol";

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
export const effectsKey = (harness: HarnessInfo, authority: Authority): string => `${harness.closure_hash ?? "no hash"}:${authority ?? "no mode"}`;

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

/** The built-ins of `tools` that run a tool by name, which say nothing of which one. */
const BY_NAME: ReadonlySet<string> = new Set(["call_tool", "mcp_call", "dispatch", "dispatch_all"]);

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
  const typed = effects.filter((effect) => effect.startsWith("tools.")).map((effect) => effect.slice("tools.".length)).filter((tool) => tool !== "refuse");
  const named = [...new Set([...named_tools, ...typed.filter((tool) => !BY_NAME.has(tool))])].sort();
  // A tool picked at run time is not named, so the list is never given as complete.
  const open = typed.some((tool) => BY_NAME.has(tool));
  const runs = named.length > 0 ? [`run ${named.join(", ")}${open ? " and any other tool the session allows" : ""}`] : open ? ["run any tool the session allows"] : [];
  const areas = AREAS.filter(([prefix]) => effects.some((effect) => effect.startsWith(prefix))).map(([, words]) => words);
  const known = ["tools.", ...AREAS.map(([prefix]) => prefix)];
  return [...runs, ...areas, ...effects.filter((effect) => !known.some((prefix) => effect.startsWith(prefix)))];
}
