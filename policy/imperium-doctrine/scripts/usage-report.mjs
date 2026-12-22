#!/usr/bin/env node
// Token usage report for one Claude Code session and its subagents. No dependencies. See --help.
// Reads transcripts locally and prints to stdout; nothing leaves the machine.
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

// Weighted units: list-price ratios relative to base input.
export const WEIGHTS = { input: 1, cacheRead: 0.1, cacheWrite: 1.25, output: 5 };
const ENTRANCE = /AGENTS\.leaf\.md|profiles[\\/]+AGENTS\.[\w-]+\.md/;
const GATE_ID = /^(.+)\/(gate-(?:plan|impl))-r\d+$/;
const FIX_ID = /^(.+)\/fix-r\d+$/;

const HELP = `usage: node scripts/usage-report.mjs <session.jsonl> [options]

Reports turns, context, cache read/write, output and weighted units for a root session
transcript and every subagents/agent-*.jsonl beside it, deduplicated by message id.

  --before <ISO>      frozen cutoff (with Z or an offset): root main-chain records at or after it are ignored; a
                      subagent transcript counts, whole, only if its first record is before it
                      (records it wrote after the cutoff count too)
  --subagents <dir>   subagent folder (default <session>/subagents next to the transcript)
  --json              print the full report as JSON
  --agents            also list every agent in the text report
  -h, --help          this help

Units = input + 0.1 x cache read + 1.25 x cache write + 5 x output.
Task IDs follow <node>/gate-<plan|impl>-r<N> (critic) and <node>/fix-r<N> (fixer).`;

// ---- Parsing ------------------------------------------------------------
export function readRecords(path, stats) {
  const out = [];
  for (const line of readFileSync(path, 'utf8').split('\n')) {
    if (!line.trim()) continue;
    let r;
    try { r = JSON.parse(line); } catch { stats.unknown.unparsable++; continue; }
    if (r && typeof r === 'object' && !Array.isArray(r)) out.push(r); else stats.unknown.notRecord++;
  }
  return out;
}

const textLength = (c) => typeof c === 'string' ? c.length
  : Array.isArray(c) ? c.reduce((n, b) => n + (typeof b === 'string' ? b.length : typeof b?.text === 'string' ? b.text.length : 0), 0) : 0;

/** Size of an attachment's content as the model sees it, by attachment type. */
export function attachmentSize(a) {
  if (!a) return 0;
  if (a.type === 'deferred_tools_delta') return (a.addedNames || []).join('\n').length;
  if (a.type === 'instructions') return (a.files || []).reduce((n, f) => n + (typeof f.content === 'string' ? f.content.length : 0), 0);
  return typeof a.content === 'string' ? a.content.length : 0;
}

const units = (u) => u.input * WEIGHTS.input + u.cacheRead * WEIGHTS.cacheRead + u.cacheWrite * WEIGHTS.cacheWrite + u.output * WEIGHTS.output;
// Transcript content records; host bookkeeping records carry no timestamp and are not checked.
const TIMED = new Set(['assistant', 'user', 'attachment', 'system']);
const before = (r, cutoff) => !cutoff || r.timestamp < cutoff;
/** A usage count; anything but a finite non-negative number counts as an unknown shape. */
function count(x, stats) {
  if (x == null) return 0;
  if (typeof x === 'number' && Number.isFinite(x) && x >= 0) return x;
  stats.unknown.badUsageField++;
  return 0;
}

/** A fresh per-transcript accumulator. */
function emptyAnalysis() {
  return {
    firstTimestamp: null, brief: '', profile: null, taskId: null, compactions: 0,
    firstTurn: { skillListing: 0, deferredTools: 0, instructions: 0 },
    tools: {}, toolResultChars: {}, skillCalls: 0, entranceOpens: 0, handback: null, models: {},
  };
}

/** Before the first assistant turn, size the skill listing, deferred tool list and instructions the model saw. */
function noteFirstTurnAttachment(a, attachment) {
  const t = attachment?.type;
  const key = t === 'skill_listing' ? 'skillListing' : t === 'deferred_tools_delta' ? 'deferredTools' : t === 'instructions' ? 'instructions' : null;
  if (key) a.firstTurn[key] += attachmentSize(attachment);
}

/** Take the brief from the first plain user message and add each tool result's size to its tool. */
function noteUserRecord(a, r, toolNames) {
  const c = r.message.content;
  if (!a.brief && !r.isMeta && typeof c === 'string') a.brief = c;
  if (!Array.isArray(c)) return;
  for (const b of c) {
    if (b?.type !== 'tool_result') continue;
    const name = toolNames.get(b.tool_use_id) || 'unknown';
    a.toolResultChars[name] = (a.toolResultChars[name] || 0) + textLength(b.content);
  }
}

/** Count the tool calls of one assistant message and remember their names for result sizing. */
function noteToolUses(a, m, toolNames) {
  for (const b of Array.isArray(m.content) ? m.content : []) {
    if (b?.type !== 'tool_use') continue;
    toolNames.set(b.id, b.name);
    a.tools[b.name] = (a.tools[b.name] || 0) + 1;
    if (b.name === 'Skill') a.skillCalls++;
    if (ENTRANCE.test(JSON.stringify(b.input ?? ''))) a.entranceOpens++;
    if (b.name === 'SubagentHandback' && typeof b.input?.message === 'string') a.handback = b.input.message.length;
  }
}

/** Record one assistant message's usage under its id and count its tool calls; counts unknown shapes in `stats`. */
function noteAssistantRecord(a, r, turns, toolNames, stats) {
  const m = r.message;
  const u = m?.usage;
  if (!m || !u || typeof u !== 'object') { stats.unknown.assistantWithoutUsage++; return; }
  const id = m.id || r.uuid;
  if (!m.id) stats.unknown.assistantWithoutId++;
  // Streamed blocks of one message repeat its usage; the last record carries the final count.
  turns.set(id, { model: m.model || 'unknown', input: count(u.input_tokens, stats), cacheRead: count(u.cache_read_input_tokens, stats), cacheWrite: count(u.cache_creation_input_tokens, stats), output: count(u.output_tokens, stats) });
  noteToolUses(a, m, toolNames);
}

/** Derive profile, task id, brief size, token sums, context statistics and the dominant model from the collected turns. */
function summariseAnalysis(a, turns) {
  const tag = /Profile:\s*([\w-]+)/.exec(a.brief);
  a.profile = tag ? tag[1].toLowerCase() : null;
  const task = /Task(?: ID)?:\s*`?([\w./-]*\w)/.exec(a.brief);
  a.taskId = task ? task[1] : null;
  a.briefChars = a.brief.length;
  delete a.brief;
  const list = [...turns.values()];
  const ctx = list.map((t) => t.input + t.cacheRead + t.cacheWrite);
  a.turns = list.length;
  a.input = sum(list, 'input'); a.cacheRead = sum(list, 'cacheRead'); a.cacheWrite = sum(list, 'cacheWrite'); a.output = sum(list, 'output');
  a.units = units(a);
  a.firstContext = ctx[0] ?? 0; a.finalContext = ctx.at(-1) ?? 0;
  a.medianContext = median(ctx); a.maxContext = ctx.length ? Math.max(...ctx) : 0;
  a.firstCacheRead = list[0]?.cacheRead ?? 0; a.firstCacheWrite = list[0]?.cacheWrite ?? 0;
  for (const t of list) a.models[t.model] = (a.models[t.model] || 0) + units(t);
  a.model = Object.entries(a.models).sort((x, y) => y[1] - x[1])[0]?.[0] ?? null;
  return a;
}

/** Analyse one transcript's records. `mainChain` drops sidechain records (root). */
export function analyse(records, { cutoff, mainChain = false, stats }) {
  const turns = new Map();
  const toolNames = new Map();
  const a = emptyAnalysis();
  let seenAssistant = false;
  for (const r of records) {
    if (mainChain && r.isSidechain) continue;
    if (typeof r.timestamp === 'string' && !a.firstTimestamp) a.firstTimestamp = r.timestamp;
    if (cutoff && typeof r.timestamp !== 'string') {
      // A content record of unknown time cannot be placed against the cutoff: count it, skip it.
      if (TIMED.has(r.type)) stats.unknown.missingTimestamp++;
      continue;
    }
    if (!before(r, cutoff)) continue;
    if (r.type === 'system' && r.subtype === 'compact_boundary') a.compactions++;
    if (r.type === 'attachment' && !seenAssistant) noteFirstTurnAttachment(a, r.attachment);
    if (r.type === 'user' && r.message) noteUserRecord(a, r, toolNames);
    if (r.type !== 'assistant') continue;
    seenAssistant = true;
    noteAssistantRecord(a, r, turns, toolNames, stats);
  }
  return summariseAnalysis(a, turns);
}

// ---- Statistics -----------------------------------------------------------
const sum = (xs, k) => xs.reduce((n, x) => n + (k ? x[k] : x), 0);
/** Median of a list of numbers; 0 for an empty list. */
export function median(xs) {
  if (!xs.length) return 0;
  const s = [...xs].sort((p, q) => p - q), h = s.length >> 1;
  return s.length % 2 ? s[h] : (s[h - 1] + s[h]) / 2;
}
const pct = (xs, p) => { if (!xs.length) return 0; const s = [...xs].sort((a, b) => a - b); return s[Math.min(s.length - 1, Math.ceil(p * s.length) - 1)]; };
const totals = (xs) => ({ agents: xs.length, turns: sum(xs, 'turns'), input: sum(xs, 'input'), cacheRead: sum(xs, 'cacheRead'), cacheWrite: sum(xs, 'cacheWrite'), output: sum(xs, 'output'), units: sum(xs, 'units') });
const range = (xs) => ({ min: xs.length ? Math.min(...xs) : 0, median: median(xs), max: xs.length ? Math.max(...xs) : 0 });

function groupBy(xs, keyOf) {
  const m = new Map();
  for (const x of xs) { const k = keyOf(x); if (k == null) continue; if (!m.has(k)) m.set(k, []); m.get(k).push(x); }
  return Object.fromEntries([...m].map(([k, v]) => [k, totals(v)]));
}

/** Roll a task ID up to its gate (`<node>/gate-impl`) or fix group (`<node>/fix`). */
export function gateOf(taskId) {
  const g = GATE_ID.exec(taskId || '');
  if (g) return `${g[1]}/${g[2]}`;
  const f = FIX_ID.exec(taskId || '');
  return f ? `${f[1]}/fix` : null;
}

// ---- Report ---------------------------------------------------------------
export function report(sessionPath, { cutoff = null, subagentsDir = null } = {}) {
  const stats = { unknown: { unparsable: 0, notRecord: 0, badUsageField: 0, missingTimestamp: 0, assistantWithoutUsage: 0, assistantWithoutId: 0 } };
  const root = analyse(readRecords(sessionPath, stats), { cutoff, mainChain: true, stats });
  const dir = subagentsDir || join(dirname(sessionPath), basename(sessionPath, '.jsonl'), 'subagents');
  const files = existsSync(dir) ? readdirSync(dir).filter((f) => /^agent-.*\.jsonl$/.test(f)).sort() : [];
  const agents = [];
  for (const f of files) {
    // The cutoff selects subagent transcripts by their first record and counts each one whole.
    const a = analyse(readRecords(join(dir, f), stats), { cutoff: null, stats });
    if (cutoff && !(a.firstTimestamp && a.firstTimestamp < cutoff)) continue;
    a.file = f;
    agents.push(a);
  }
  const leaves = agents.filter((a) => a.profile);
  const handbacks = leaves.map((a) => a.handback).filter((n) => n != null);
  const byProfile = groupBy(agents, (a) => a.profile);
  for (const [p, t] of Object.entries(byProfile)) {
    const xs = agents.filter((a) => a.profile === p);
    Object.assign(t, { firstContextMedian: median(xs.map((a) => a.firstContext)), finalContextMedian: median(xs.map((a) => a.finalContext)), turnsMedian: median(xs.map((a) => a.turns)) });
  }
  const sub = totals(agents);
  return {
    session: basename(sessionPath), cutoff, weights: WEIGHTS,
    root: { ...root, units: root.units },
    subagents: sub,
    total: { units: root.units + sub.units },
    byProfile, byModel: groupBy(agents, (a) => a.model),
    byTask: groupBy(agents, (a) => a.taskId), byGate: groupBy(agents, (a) => gateOf(a.taskId)),
    firstTurn: {
      firstContext: range(agents.map((a) => a.firstContext)),
      cacheRead: range(agents.map((a) => a.firstCacheRead)), cacheWrite: range(agents.map((a) => a.firstCacheWrite)),
      skillListing: range(agents.map((a) => a.firstTurn.skillListing)),
      deferredTools: range(agents.map((a) => a.firstTurn.deferredTools)),
      instructions: range(agents.map((a) => a.firstTurn.instructions)),
      brief: range(agents.map((a) => a.briefChars)),
    },
    leaves: {
      tagged: leaves.length, openedEntranceOrProfile: leaves.filter((a) => a.entranceOpens > 0).length,
      skillCalls: sum(leaves, 'skillCalls'),
      handbacks: { count: handbacks.length, chars: sum(handbacks), mean: handbacks.length ? sum(handbacks) / handbacks.length : 0, p90: pct(handbacks, 0.9) },
    },
    unknownShapes: { ...stats.unknown, total: Object.values(stats.unknown).reduce((n, x) => n + x, 0) },
    agents: agents.map(({ models, ...a }) => a),
  };
}

const n = (x) => Math.round(x).toLocaleString('en-US');
const M = (x) => `${(x / 1e6).toFixed(x >= 1e9 ? 0 : 2)}M`;
const line = (t) => `turns ${n(t.turns)}; cache read ${M(t.cacheRead)}, write ${M(t.cacheWrite)}, output ${M(t.output)}, input ${n(t.input)}; ${M(t.units)} units`;

/** Render a report object as plain text; listAgents adds one line per agent. */
export function formatText(r, { listAgents = false } = {}) {
  const o = [];
  const rr = r.root;
  o.push(`Session ${r.session}${r.cutoff ? `, before ${r.cutoff}` : ''}`);
  o.push(`Root: ${line(rr)}; ${rr.compactions} compactions; context median ${n(rr.medianContext)}, max ${n(rr.maxContext)}`);
  o.push(`Root tool results: ${Object.entries(rr.toolResultChars).sort((a, b) => b[1] - a[1]).slice(0, 6).map(([k, v]) => `${k} ${rr.tools[k] ?? 0} calls ${n(v)} chars`).join('; ')}`);
  o.push(`Subagents: ${r.subagents.agents} (${r.leaves.tagged} tagged); ${line(r.subagents)}`);
  o.push(`Total: ${M(r.total.units)} units`);
  o.push('', 'By profile (untagged = no "Profile:" in the brief):');
  for (const [p, t] of Object.entries(r.byProfile).sort((a, b) => b[1].units - a[1].units))
    o.push(`  ${p}: ${t.agents} agents, ${n(t.turns)} turns, ${M(t.units)} units (${(100 * t.units / r.total.units).toFixed(1)}%); first context median ${n(t.firstContextMedian)}, final median ${n(t.finalContextMedian)}, turns median ${n(t.turnsMedian)}`);
  o.push('', 'By model:');
  for (const [m, t] of Object.entries(r.byModel)) o.push(`  ${m}: ${t.agents} agents, ${M(t.units)} units`);
  const f = r.firstTurn, rg = (x) => `min ${n(x.min)}, median ${n(x.median)}, max ${n(x.max)}`;
  o.push('', 'Subagent first turn:',
    `  context ${rg(f.firstContext)}`, `  cache read ${rg(f.cacheRead)}`, `  cache write ${rg(f.cacheWrite)}`,
    `  skill listing chars ${rg(f.skillListing)}`, `  deferred tool names chars ${rg(f.deferredTools)}`,
    `  instructions (CLAUDE.md chain, memory) chars ${rg(f.instructions)}`, `  brief chars ${rg(f.brief)}`);
  const l = r.leaves;
  o.push('', `Tagged leaves opening the leaf entrance or a profile: ${l.openedEntranceOrProfile} of ${l.tagged}; Skill calls ${l.skillCalls}`);
  o.push(`Hand-backs: ${l.handbacks.count}, ${n(l.handbacks.chars)} chars, mean ${n(l.handbacks.mean)}, p90 ${n(l.handbacks.p90)}`);
  const gates = Object.entries(r.byGate);
  if (gates.length) { o.push('', 'By gate:'); for (const [g, t] of gates) o.push(`  ${g}: ${t.agents} agents, ${M(t.units)} units`); }
  if (listAgents) {
    o.push('', 'Agents (file, profile, task, turns, first/final context, units, hand-back chars):');
    for (const a of r.agents) o.push(`  ${a.file} ${a.profile ?? '-'} ${a.taskId ?? '-'} ${a.turns} ${n(a.firstContext)}/${n(a.finalContext)} ${M(a.units)} ${a.handback ?? '-'}`);
  }
  o.push('', `Unknown shapes: ${r.unknownShapes.total} (unparsable ${r.unknownShapes.unparsable}, not a record ${r.unknownShapes.notRecord}, bad usage field ${r.unknownShapes.badUsageField}, missing timestamp ${r.unknownShapes.missingTimestamp}, assistant without usage ${r.unknownShapes.assistantWithoutUsage}, without id ${r.unknownShapes.assistantWithoutId})`);
  return o.join('\n');
}

function main(argv) {
  const opts = { cutoff: null, subagentsDir: null, json: false, agents: false };
  let session = null;
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === '-h' || a === '--help') { console.log(HELP); return 0; }
    else if (a === '--before' || a === '--subagents') {
      const v = argv[++i];
      if (v == null || v.startsWith('-')) { console.error(`${a} needs a value\n\n${HELP}`); return 2; }
      if (a === '--before') opts.cutoff = v; else opts.subagentsDir = v;
    }
    else if (a === '--json') opts.json = true;
    else if (a === '--agents') opts.agents = true;
    else if (!session && !a.startsWith('-')) session = a;
    else { console.error(`unknown argument: ${a}\n\n${HELP}`); return 2; }
  }
  if (!session) { console.error(HELP); return 2; }
  // An offset-less ISO time would be read as local time, so the zone must be explicit.
  if (opts.cutoff && (Number.isNaN(Date.parse(opts.cutoff)) || !/(?:Z|[+-]\d{2}:?\d{2})$/i.test(opts.cutoff))) {
    console.error(`--before: needs an ISO timestamp with Z or an offset: ${opts.cutoff}\n\n${HELP}`);
    return 2;
  }
  if (opts.cutoff) opts.cutoff = new Date(opts.cutoff).toISOString();
  if (!existsSync(session)) { console.error(`transcript not found: ${session}`); return 2; }
  const r = report(session, opts);
  console.log(opts.json ? JSON.stringify(r, null, 2) : formatText(r, { listAgents: opts.agents }));
  return 0;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === resolve(process.argv[1])) process.exitCode = main(process.argv.slice(2));
