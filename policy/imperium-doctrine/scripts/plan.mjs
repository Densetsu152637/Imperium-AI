#!/usr/bin/env node
// Plan tool: a plan or roadmap kept as data (one JSON file per node) instead of one huge Markdown file.
//
//   node scripts/plan.mjs <command> --plan <dir> [--json] [--if-revision <revision>] ...
//   revision                                  pass this fingerprint to each decision read and the resulting edit
//   init --title <t>                          start a plan in <dir>
//   add <ID> --title <t> [--group g --kind k --size s --status s --repo r --path p --depends A,B --accept text
//                         --security --reason r --notes n]    (--repo, --path and --accept repeat)
//   set <ID> <field> <value>... [--pr o/r#N --issue o/r#N --accept text --check n --uncheck n --note text]
//   dep add|rm <ID> <DEP>...
//   merge <A> <B>... --as <A>                 union the nodes into one (pending nodes only; refuses cycles and security mixes)
//   split <ID> --part <NEW>=<n,n> [--part-title <NEW>=<title>]...
//   move-to-issue <ID> <owner/repo#N>         the node becomes an issue; dependents get a note
//   gate add <ID> [--title t --group g --node n]... | gate show|open|close <ID>
//   show <ID> | list [--status s --group g --kind k --security] | ready | oversplit | check [--strict]
//   render [--out <dir>]                      plan.md, plan.mmd and plan.dot (default <plan>/render)
//   import-md <plan.md> [--source-ref ref --alias-map <file>]   import a staged plan or ecosystem roadmap
//
// Exit 0 on success, 1 on an error or a failed check, 2 on a usage error. No error escapes as a throw. The library is in
// scripts/plan/; the guide is guides/plan-tool.md.
import fs from 'node:fs';
import path from 'node:path';
import { isMain } from './hooks/lib/hook-io.mjs';
import { checkPlan, formatFindings } from './plan/check.mjs';
import { chainRoot, oversplitChains, readyNodes } from './plan/graph.mjs';
import { parseStagedPlan } from './plan/importmd.mjs';
import { addNode, editDeps, editGate, logRevision, mergeNodes, moveToIssue, setFields, splitNode } from './plan/ops.mjs';
import { renderPlan } from './plan/render.mjs';
import { attempt, err, idCompare, ok, usageErr } from './plan/result.mjs';
import { isEcosystemRoadmap, parseEcosystemRoadmap } from './plan/roadmap-import.mjs';
import { SCHEMA_VERSION } from './plan/schema.mjs';
import { cloneState, commitChanges, loadPlan, planPaths, planRevision, readPlanDir, saveState, sortKeys, stringify, withLock } from './plan/store.mjs';

const USAGE = 'usage: plan.mjs init|add|set|dep|merge|split|move-to-issue|gate|revision|show|list|ready|oversplit|check|render|import-md --plan <dir> [--json] [--if-revision <revision>] (see the header of scripts/plan.mjs)';
const BOOL_FLAGS = new Set(['json', 'security', 'strict', 'help']);
const VALUE_FLAGS = new Set(['if-revision', 'plan', 'title', 'group', 'kind', 'size', 'status', 'repo', 'path', 'depends', 'accept', 'notes', 'note', 'reason', 'pr', 'issue', 'check', 'uncheck', 'as', 'part', 'part-title', 'out', 'node', 'source-ref', 'alias-map']);

/** Split argv into positionals and flags; a value flag collects every value given (always a list). */
export function parseArgv(argv) {
  const pos = [];
  const flags = {};
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (!a.startsWith('--')) { pos.push(a); continue; }
    const name = a.slice(2);
    if (BOOL_FLAGS.has(name)) flags[name] = true;
    else if (VALUE_FLAGS.has(name)) {
      if (i + 1 >= argv.length || /^--if-revision(?:=|$)/.test(argv[i + 1])) return usageErr(`--${name} needs a value`);
      (flags[name] ??= []).push(argv[++i]);
    } else return usageErr(`unknown flag ${a}`);
  }
  return ok({ pos, flags });
}

const one = (f, k) => f[k]?.[f[k].length - 1];
const csv = (f, k) => (f[k] ?? []).flatMap((v) => v.split(',')).map((x) => x.trim()).filter(Boolean);
const pad = (rows) => {
  const w = rows[0].map((_, c) => Math.max(...rows.map((r) => String(r[c]).length)));
  return rows.map((r) => r.map((x, c) => String(x).padEnd(w[c])).join('  ').trimEnd()).join('\n');
};
const nodeLine = (n) => [n.id, n.status, n.group, n.kind, n.size ?? '-', n.security ? 'security' : '', n.title];

/** Keep the snapshot stable through the last render rename. Check also needs malformed records. */
function reading(ctx, fn, load = loadSnapshot) {
  return withLock(ctx.dir, () => {
    const state = load(ctx);
    return state.ok ? fn(state.value) : state;
  }, ctx);
}

/** Compare under the lock before using the snapshot for either a decision or an edit. */
function loadSnapshot(ctx) {
  const state = loadPlan(ctx.dir);
  if (!state.ok || ctx.expected === undefined) return state;
  return planRevision(state.value) === ctx.expected ? state : err('stale revision: read the plan again before editing');
}

/** Run an edit under the lock: load, apply to a clone, save only the difference, all or nothing. */
function editing(ctx, fn) {
  return withLock(ctx.dir, () => {
    const before = loadSnapshot(ctx);
    if (!before.ok) return before;
    const after = cloneState(before.value);
    const done = fn(after);
    if (!done.ok) return done;
    const saved = saveState(ctx.dir, before.value, after, ctx.io);
    return saved.ok ? done : saved;
  }, ctx);
}

const COMMANDS = {
  revision: (ctx) => reading(ctx, (state) => {
    const revision = planRevision(state);
    return ok({ text: revision, data: { revision } });
  }),
  init(ctx, pos, f) {
    const title = one(f, 'title');
    if (!title?.trim()) return usageErr('init needs --title');
    const made = attempt(() => fs.mkdirSync(planPaths(ctx.dir).nodes, { recursive: true }));
    if (!made.ok) return made;
    return withLock(ctx.dir, () => {
      if (fs.existsSync(planPaths(ctx.dir).plan)) return err(`a plan already exists in ${ctx.dir}`);
      const state = { plan: { schema: SCHEMA_VERSION, title: title.trim(), groups: [], gates: [], revisions: [], moves: [] }, nodes: new Map() };
      logRevision(state, ctx.now, 'init', 'plan created');
      const saved = commitChanges([{ file: planPaths(ctx.dir).plan, content: stringify(state.plan) }], ctx.io);
      return saved.ok ? ok({ text: `started plan "${title.trim()}" in ${ctx.dir}`, data: { dir: ctx.dir, title: title.trim() } }) : saved;
    }, ctx);
  },
  add: (ctx, [, id], f) => editing(ctx, (s) => addNode(s, {
    id, title: one(f, 'title'), group: one(f, 'group'), kind: one(f, 'kind'), size: one(f, 'size'), status: one(f, 'status'),
    security: f.security === true, reason: one(f, 'reason'), repos: csv(f, 'repo'), paths: f.path ?? [], depends: csv(f, 'depends'), accept: f.accept ?? [], notes: one(f, 'notes') ?? '',
  })),
  set(ctx, [, id, ...rest], f) {
    if (rest.length % 2) return usageErr('set takes <ID> then pairs of <field> <value>');
    const pairs = [];
    for (let i = 0; i < rest.length; i += 2) pairs.push([rest[i], rest[i + 1]]);
    const extra = { pr: f.pr, issue: f.issue, accept: f.accept, check: f.check, uncheck: f.uncheck, note: f.note };
    if (!pairs.length && !Object.values(extra).some(Boolean)) return usageErr('set needs a field and value, or --pr, --issue, --accept, --check, --uncheck or --note');
    return editing(ctx, (s) => setFields(s, id, pairs, extra));
  },
  dep(ctx, [, action, id, ...deps]) {
    if (!['add', 'rm'].includes(action)) return usageErr('usage: dep add|rm <ID> <DEP>...');
    return editing(ctx, (s) => editDeps(s, action, id, deps));
  },
  merge: (ctx, [, ...ids], f) => editing(ctx, (s) => mergeNodes(s, ids, one(f, 'as'), ctx.now)),
  split(ctx, [, id], f) {
    const titles = new Map((f['part-title'] ?? []).map((t) => [t.split('=')[0], t.slice(t.indexOf('=') + 1)]));
    const parts = [];
    for (const p of f.part ?? []) {
      const m = /^([^=]+)=([\d,\s]+)$/.exec(p);
      if (!m) return usageErr(`--part must look like NEWID=1,2 (got ${p})`);
      parts.push({ id: m[1], title: titles.get(m[1]), items: m[2].split(',').filter((x) => x.trim()).map(Number) });
    }
    return editing(ctx, (s) => splitNode(s, id, parts, ctx.now));
  },
  'move-to-issue': (ctx, [, id, ref]) => editing(ctx, (s) => moveToIssue(s, id, ref, ctx.now)),
  gate(ctx, [, action, id], f) {
    if (action === 'show') return reading(ctx, ({ plan }) => {
      const gate = plan.gates.find((item) => item.id === id);
      if (!gate) return err(`no gate ${id}`);
      const lines = [`${gate.id}: ${gate.title} (${gate.open ? 'open' : 'closed'})`,
        `held groups: ${gate.groups.join(', ') || 'none'}`, `held nodes: ${gate.nodes.join(', ') || 'none'}`,
        `prerequisites: ${[...(gate.dependsOnNodes ?? []), ...(gate.dependsOnGates ?? []).map((key) => `gate ${key}`)].join(', ') || 'none'}`,
        ...(gate.acceptance ?? []).map((item) => `- [${item.done ? 'x' : ' '}] ${item.text}`)];
      return ok({ text: lines.join('\n'), data: gate });
    });
    if (!['add', 'open', 'close'].includes(action)) return usageErr('usage: gate add|show|open|close <ID>');
    return editing(ctx, (s) => editGate(s, action, id, { title: one(f, 'title'), groups: f.group, nodes: f.node }, ctx.now));
  },
  show: (ctx, [, id]) => reading(ctx, ({ nodes, plan }) => {
    const n = nodes.get(id) ?? (plan.source && [...nodes.values()].find((node) => node.aliases.includes(id)));
    if (!n && plan.source) {
      const move = plan.moves.find((item) => item.id === id || item.aliases?.includes(id));
      if (move) return ok({ text: `${move.id} moved to ${move.ref}`, data: move });
    }
    if (!n) return err(`no node ${id}`);
    const text = [`${n.id}: ${n.title}`, `status ${n.status}${n.blockedReason ? ` (${n.blockedReason})` : ''}, group ${n.group}, kind ${n.kind}, size ${n.size ?? 'unset'}${n.security ? `, security: ${n.securityReason}` : ''}`,
      `depends on: ${n.depends.join(', ') || 'none'}`, n.aliases.length ? `aliases: ${n.aliases.join(', ')}` : '', n.repos.length ? `repos: ${n.repos.join(', ')}` : '', n.paths.length ? `paths: ${n.paths.join(', ')}` : '',
      n.prs.length ? `prs: ${n.prs.join(', ')}` : '', n.issues.length ? `issues: ${n.issues.join(', ')}` : '',
      ...n.acceptance.map((a, i) => `  ${i + 1}. [${a.done ? 'x' : ' '}] ${a.text}${a.origin !== n.id ? ` (from ${a.origin})` : ''}`), n.notes ? `notes: ${n.notes}` : ''].filter(Boolean).join('\n');
    return ok({ text, data: n });
  }),
  list: (ctx, _pos, f) => reading(ctx, ({ nodes }) => {
    const want = (k, v) => !f[k] || f[k].includes(v);
    const rows = [...nodes.values()].filter((n) => want('status', n.status) && want('group', n.group) && want('kind', n.kind) && (!f.security || n.security)).sort((a, b) => idCompare(a.id, b.id));
    return ok({ text: rows.length ? pad(rows.map(nodeLine)) : 'no matching nodes', data: rows });
  }),
  ready: (ctx) => reading(ctx, ({ plan, nodes }) => {
    const rows = readyNodes(plan, nodes);
    return ok({ text: rows.length ? pad(rows.map(nodeLine)) : 'nothing is ready', data: rows.map((n) => n.id) });
  }),
  oversplit: (ctx) => reading(ctx, (state) => {
    const canMerge = (ids) => mergeNodes(cloneState(state), ids, chainRoot(state.nodes, ids), ctx.now).ok;
    const chains = oversplitChains(state.nodes, canMerge);
    const proposals = chains.map((ids) => {
      const as = chainRoot(state.nodes, ids);
      return { group: state.nodes.get(ids[0]).group, nodes: ids, as, command: `merge ${ids.join(' ')} --as ${as}` };
    });
    const text = proposals.length ? proposals.map((p) => `${p.group}: ${p.nodes.join(', ')}  ->  plan.mjs ${p.command}`).join('\n') : 'no oversplit chains';
    return ok({ text, data: { proposals } });
  }),
  check: (ctx, _pos, f) => reading(ctx, (state) => {
    const findings = checkPlan(state);
    const errors = findings.filter((x) => x.level === 'error').length;
    const failed = errors > 0 || (f.strict === true && findings.length > 0);
    return ok({ text: formatFindings(findings, state.nodes.length), data: { ok: !failed, errors, warnings: findings.length - errors, findings }, code: failed ? 1 : 0 });
  }, ({ dir }) => readPlanDir(dir)),
  render: (ctx, _pos, f) => reading(ctx, ({ plan, nodes }) => {
    const out = path.resolve(one(f, 'out') ?? path.join(ctx.dir, 'render'));
    const files = renderPlan(plan, [...nodes.values()]);
    const saved = commitChanges(Object.entries(files).map(([name, content]) => ({ file: path.join(out, name), content })), ctx.io);
    return saved.ok ? ok({ text: `rendered ${Object.keys(files).join(', ')} to ${out}`, data: { out, files: Object.keys(files) } }) : saved;
  }),
  'import-md'(ctx, [, file], flags) {
    if (!file) return usageErr('import-md needs the path of a plan Markdown file');
    const text = attempt(() => fs.readFileSync(file, 'utf8'));
    if (!text.ok) return err(`cannot read ${file}: ${text.error}`);
    const roadmap = isEcosystemRoadmap(text.value);
    const aliasFile = one(flags, 'alias-map');
    if (!roadmap && (aliasFile || one(flags, 'source-ref'))) return usageErr('--source-ref and --alias-map apply to ecosystem roadmap import');
    const aliasMap = aliasFile ? attempt(() => fs.readFileSync(aliasFile, 'utf8')) : ok(undefined);
    if (!aliasMap.ok) return err(`cannot read ${aliasFile}: ${aliasMap.error}`);
    const parsed = roadmap
      ? parseEcosystemRoadmap(text.value, { sourceRef: one(flags, 'source-ref') ?? path.basename(file), aliasMap: aliasMap.value })
      : parseStagedPlan(text.value);
    if (!parsed.ok) return parsed;
    if (ctx.expected === undefined) {
      const made = attempt(() => fs.mkdirSync(planPaths(ctx.dir).nodes, { recursive: true }));
      if (!made.ok) return made;
    }
    return withLock(ctx.dir, () => {
      const exists = fs.existsSync(planPaths(ctx.dir).plan);
      if (!exists && ctx.expected !== undefined) return err('stale revision: no existing plan to import into');
      const before = exists ? loadSnapshot(ctx) : ok({ plan: { schema: SCHEMA_VERSION, title: parsed.value.title, groups: [], gates: [], revisions: [], moves: [] }, nodes: new Map() });
      if (!before.ok) return before;
      const after = cloneState(before.value);
      if (after.plan.source && parsed.value.source) return err('the plan already has a roadmap source; nothing was imported');
      if (parsed.value.source) after.plan.source = parsed.value.source;
      for (const n of parsed.value.nodes) {
        if (after.nodes.has(n.id)) return err(`node ${n.id} already exists in the plan; nothing was imported`);
        after.nodes.set(n.id, n);
      }
      for (const g of parsed.value.groups) if (!after.plan.groups.some((x) => x.id === g.id)) after.plan.groups.push(g);
      for (const key of ['gates', 'moves']) {
        for (const item of parsed.value[key] ?? []) {
          if (after.plan[key].some((existing) => existing.id === item.id)) return err(`${item.id} already exists in ${key}; nothing was imported`);
          after.plan[key].push(item);
        }
      }
      const check = checkPlan({ plan: after.plan, nodes: [...after.nodes.values()], problems: [] }).filter((x) => x.level === 'error');
      if (check.length) return err(`the imported plan is not valid: ${check[0].message}; nothing was imported`);
      logRevision(after, ctx.now, 'import-md', `imported ${parsed.value.nodes.length} node(s) from ${path.basename(file)}`);
      const saved = saveState(ctx.dir, before.value, after, ctx.io);
      const n = parsed.value.nodes.length;
      const summary = parsed.value.source ? {
        edges: parsed.value.nodes.reduce((total, node) => total + node.depends.length, 0),
        groups: parsed.value.groups.length, gates: parsed.value.gates.length, moves: parsed.value.moves.length,
        source: parsed.value.source,
      } : {};
      return saved.ok ? ok({ text: `imported ${n} node(s) into ${ctx.dir}`, data: { imported: n, ids: parsed.value.nodes.map((x) => x.id).sort(idCompare), ...summary } }) : saved;
    }, ctx);
  },
};

/**
 * Run one command. Returns a Result of the output text (`code` is a non-zero exit code for a failed check).
 * opts: { env, now (a Date), io (fs functions for tests), lockWaitMs }; the environment variables DOCTRINE_PLAN_DIR,
 * DOCTRINE_PLAN_NOW (an ISO time) and DOCTRINE_PLAN_LOCK_WAIT_MS set the plan directory, the clock and the lock wait.
 */
export function run(argv, opts = {}) {
  const env = opts.env ?? process.env;
  const parsed = parseArgv(argv);
  if (!parsed.ok) return parsed;
  const { pos, flags } = parsed.value;
  const cmd = pos[0];
  const known = cmd !== undefined && Object.hasOwn(COMMANDS, cmd);
  if (!known || flags.help) return usageErr(cmd && !known ? `unknown command ${cmd}\n${USAGE}` : USAGE);
  const dir = one(flags, 'plan') ?? env.DOCTRINE_PLAN_DIR;
  if (!dir) return usageErr('give --plan <dir> (or set DOCTRINE_PLAN_DIR)');
  const now = opts.now ?? new Date(env.DOCTRINE_PLAN_NOW || Date.now());
  const expected = one(flags, 'if-revision');
  if (flags['if-revision'] && (flags['if-revision'].length !== 1 || !/^[0-9a-f]{64}$/.test(expected))) {
    return usageErr('--if-revision needs exactly one revision from the revision command');
  }
  if (expected !== undefined && ['init', 'revision', 'check'].includes(cmd)) {
    return usageErr(`--if-revision is not supported by ${cmd}`);
  }
  const ctx = { expected, dir: path.resolve(dir), now, io: opts.io, lockWaitMs: opts.lockWaitMs ?? (env.DOCTRINE_PLAN_LOCK_WAIT_MS ? Number(env.DOCTRINE_PLAN_LOCK_WAIT_MS) : undefined) };
  if (['add', 'set', 'show', 'move-to-issue', 'split', 'dep'].includes(cmd) && !pos[1]) return usageErr(`${cmd} needs a node ID`);
  const r = COMMANDS[cmd](ctx, pos, flags);
  if (!r.ok) return r;
  const { text, data, code } = r.value;
  return { ok: true, value: flags.json ? JSON.stringify(sortKeys(data ?? { ok: true })) : text, code: code ?? 0 };
}

/** CLI entry: prints the output or the message and returns the exit code. */
export function main(argv, opts = {}) {
  let result;
  try {
    result = run(argv, opts);
  } catch (e) {
    result = err(e instanceof Error ? e.message : String(e));
  }
  if (result.ok) {
    process.stdout.write(`${result.value}\n`);
    return result.code ?? 0;
  }
  process.stderr.write(argv.includes('--json') ? `${JSON.stringify({ ok: false, error: result.error })}\n` : `plan: ${result.error}\n`);
  return result.usage ? 2 : 1;
}

if (isMain(import.meta.url)) process.exitCode = main(process.argv.slice(2));
