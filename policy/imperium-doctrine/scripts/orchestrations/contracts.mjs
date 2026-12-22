// Contracts, fixtures and golden traces for the built-in workflows. Each orchestrations/<name>/ holds contract.json
// (args, returns, phases, roles, tier rules), fixture.json (canned results by label) and trace.golden.json (the
// expected trace per tier). The format is described in orchestrations/README.md.
import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { parseLiteral } from '../check-docs/workflow-scripts.mjs';
import { schemaProblems, valueProblems } from './schema.mjs';
import { EVENT_FIELDS, formatGolden, runWorkflow, settle, tryResult } from './trace.mjs';

export const TIERS = [1, 2, 3];
const WRITES = ['none', 'report', 'worktree'];
const META_HEAD = 'export const meta = ';
const readJson = (path) => JSON.parse(readFileSync(path, 'utf8'));
const canonical = (event) => JSON.stringify(Object.fromEntries(EVENT_FIELDS.map((f) => [f, event[f] ?? null])));
const bareName = (name) => name.replace(/^doctrine:/, '');

/** Names of the orchestrations under `root`/orchestrations, sorted. */
export function listOrchestrations(root) {
  const dir = join(root, 'orchestrations');
  if (!existsSync(dir)) return [];
  return readdirSync(dir).filter((name) => statSync(join(dir, name)).isDirectory()).sort();
}

/**
 * The meta literal of a script, as a Result. It is parsed by the docs checker's rule-16 literal parser, so it is never
 * evaluated: an identifier, call or spread in meta is a problem here.
 */
export function metaOf(source) {
  const start = source.search(/^export const meta = /m);
  if (start < 0) return { ok: false, problem: 'no `export const meta = {` literal' };
  return tryResult(() => parseLiteral(source, start + META_HEAD.length).value);
}

/** Problems with a contract, against its script's meta and the agent profiles on disk. */
export function contractProblems(contract, { name, source, root }) {
  const out = [];
  const need = (ok, message) => { if (!ok) out.push(message); };
  need(contract.name === name, `name "${contract.name}" must equal the directory "${name}"`);
  need(contract.source === `workflows/${name}.js`, `source must be workflows/${name}.js`);
  need(typeof contract.description === 'string' && contract.description.length > 0 && !contract.description.includes('\n'), 'description must be one non-empty line');
  need(Array.isArray(contract.tiers) && contract.tiers.length > 0 && contract.tiers.every((t) => TIERS.includes(t)), 'tiers must list 1, 2 or 3');
  const parsed = source ? metaOf(source) : null;
  if (parsed && !parsed.ok) out.push(`meta is not a pure literal, so the script is not run: ${parsed.problem}`);
  const meta = parsed?.ok ? parsed.value : null;
  if (meta && Array.isArray(meta.phases)) {
    const titles = meta.phases.map((p) => p.title);
    need(JSON.stringify(contract.phases) === JSON.stringify(titles), `phases ${JSON.stringify(contract.phases)} must equal the script's meta.phases ${JSON.stringify(titles)}`);
  }
  need(Array.isArray(contract.phases) && contract.phases.length > 0, 'phases must be a non-empty array');
  need(contract.roles && typeof contract.roles === 'object' && Object.keys(contract.roles).length > 0, 'roles must name at least one role');
  for (const [role, entry] of Object.entries(contract.roles ?? {})) {
    need(/^doctrine:[a-z-]+$/.test(entry.profile ?? ''), `role ${role}: profile must be doctrine:<name>`);
    if (root && /^doctrine:[a-z-]+$/.test(entry.profile ?? '')) {
      const file = join(root, 'agents', `${entry.profile.slice('doctrine:'.length)}.md`);
      need(existsSync(file), `role ${role}: no agents/ file for ${entry.profile}`);
    }
    need(Array.isArray(entry.phases) && entry.phases.every((p) => (contract.phases ?? []).includes(p)), `role ${role}: phases must be contract phases`);
  }
  for (const key of ['args', 'returns']) {
    const schema = contract[key];
    need(schema && schema.type === 'object', `${key} must be an object schema`);
    out.push(...schemaProblems(schema ?? {}, `${key}`).map((p) => `${p}`));
  }
  const tierKeys = Object.keys(contract.tierRules ?? {}).sort();
  need(JSON.stringify(tierKeys) === JSON.stringify([...(contract.tiers ?? [])].map(String).sort()), 'tierRules must have one entry per listed tier');
  for (const [tier, text] of Object.entries(contract.tierRules ?? {})) {
    need(typeof text === 'string' && text.length > 0, `tierRules ${tier} must be non-empty text`);
  }
  for (const [tier, cap] of Object.entries(contract.maxAgents ?? {})) {
    need((contract.tiers ?? []).includes(Number(tier)) && Number.isInteger(cap) && cap > 0, `maxAgents ${tier} must be a positive count for a listed tier`);
  }
  // childBudget names, per child workflow, the input field that gives the agent allowance of one child run (tier 1).
  for (const [child, field] of Object.entries(contract.childBudget ?? {})) {
    need(typeof field === 'string' && field.length > 0, `childBudget ${child} must name an input field`);
  }
  need(contract.effects && WRITES.includes(contract.effects.writes), `effects.writes must be one of ${WRITES.join(', ')}`);
  // 0.14.0 (DCT-LEAFDRAFT/1): the implementer of implement-node pushes its own feature branch and opens a draft PR, so that
  // one workflow declares pushes and opensPrs true; no library workflow merges.
  for (const key of ['pushes', 'merges', 'opensPrs']) {
    const allowed = name === 'implement-node' && key !== 'merges' ? true : false;
    need(contract.effects?.[key] === allowed, `effects.${key} must be ${allowed}: library workflows never ${key === 'pushes' ? 'push' : key === 'merges' ? 'merge' : 'open PRs'}${allowed ? ' except implement-node (own feature branch, draft PR)' : ''}`);
  }
  if (contract.argsShorthand !== undefined) need(typeof contract.argsShorthand === 'string', 'argsShorthand must be text');
  return out;
}

/** Problems with a fixture against the contract: its args, every canned return and that it names only the contract's tiers. */
export function fixtureProblems(fixture, contract) {
  const out = [];
  if (!fixture || typeof fixture !== 'object') return ['fixture.json must be an object'];
  for (const key of ['args', 'agents', 'workflows']) {
    if (fixture[key] === undefined || typeof fixture[key] !== 'object' || Array.isArray(fixture[key])) out.push(`fixture.${key} must be an object`);
  }
  for (const problem of valueProblems(contract.args, { ...(fixture.args ?? {}), tier: 1 })) out.push(`fixture args: ${problem}`);
  for (const [key, failure] of Object.entries(fixture.failures ?? {})) {
    const where = `fixture failure ${key}`;
    if (!failure || typeof failure !== 'object' || Array.isArray(failure)) { out.push(`${where} must be an object`); continue; }
    if (!TIERS.includes(failure.tier)) out.push(`${where}: tier must be 1, 2 or 3`);
    if (!failure.agents || typeof failure.agents !== 'object') out.push(`${where}: agents must be an object`);
    if (!Array.isArray(failure.expect?.labels)) out.push(`${where}: expect.labels must list the agent and workflow labels in order`);
  }
  return out;
}

/** The contract, fixture and script text of an orchestration. A contract whose source is not the library script is refused unread. */
export function loadOrchestration(root, name) {
  const dir = join(root, 'orchestrations', name);
  const contract = readJson(join(dir, 'contract.json'));
  const fixture = readJson(join(dir, 'fixture.json'));
  if (contract.source !== `workflows/${name}.js`) {
    throw new Error(`source ${JSON.stringify(contract.source)} must be workflows/${name}.js, so the file is not read or run`);
  }
  return { contract, fixture, source: readFileSync(join(root, contract.source), 'utf8') };
}

/**
 * Run every tier of an orchestration under its fixture. The contract's source is checked to be the library script of
 * this name before it is read: a contract that points anywhere else is refused, and its file is never executed.
 */
export async function runOrchestration(root, name) {
  return runLoaded(root, loadOrchestration(root, name));
}

/** Run every tier of an orchestration that is already loaded, then observe the child runs of each capped tier. */
export async function runLoaded(root, { contract, fixture, source }) {
  // The meta literal is parsed before anything runs: a non-literal meta (a call, an assignment, a variable) is refused
  // here, so no script code executes just to be reported as a problem afterwards.
  const meta = metaOf(source);
  if (!meta.ok) throw new Error(`meta is not a pure literal, so the script is not run: ${meta.problem}`);
  const runs = {};
  for (const tier of contract.tiers) {
    runs[tier] = await runWorkflow({ source, args: { ...fixture.args, tier }, tier, fixture });
    if (contract.maxAgents?.[tier] !== undefined) await observeChildren(root, contract, runs[tier], tier);
  }
  return { contract, fixture, source, runs };
}

/**
 * Run each resolved child workflow call of a run, as the child's own script under the child's own fixture, given the
 * tier, allowance and fix-round routing controls the parent passed. The agents it actually calls are counted, so a child that spends more
 * than its allowance is seen, whatever the parent declared. The outcome of each call is kept on `run.observed`, a Map
 * from the call to { agents, problem }; it never throws.
 */
export async function observeChildren(root, contract, run, tier) {
  run.observed = new Map();
  for (const child of run.children) {
    if (!child.resolved) continue;
    const bare = bareName(child.name);

    const outcome = await settle(async () => {
      const loaded = loadOrchestration(root, bare);
      const field = contract.childBudget?.[bare];
      const args = { ...loaded.fixture.args, tier: child.input?.tier ?? tier, ...(field ? { [field]: child.input?.[field] } : {}) };
      // A conflict skips classification. Keep fixture IDs so labels still match the recorded agents.
      if (bare === 'fix-round') {
        args.kind = child.input?.kind;
        args.maxRounds = child.input?.maxRounds;
      }
      const childRun = await runWorkflow({ source: loaded.source, args, tier: args.tier, fixture: loaded.fixture });
      if (childRun.error !== null) return { agents: 0, problem: `the child run stopped with an error: ${childRun.error}` };
      if (childRun.children.length > 0) return { agents: 0, problem: 'the child calls child workflows of its own, which are not counted' };
      if (childRun.missing.length > 0) return { agents: 0, problem: `the child fixture has no ${childRun.missing.join(', ')}` };
      return { agents: childRun.trace.length, problem: null };
    });
    run.observed.set(child, outcome.ok ? outcome.value : { agents: 0, problem: outcome.problem });
  }
}

/**
 * The agents the child runs of a tier made, as observed by `observeChildren`, against the allowance each was given
 * (the input field named by `childBudget`). Returns the observed total and the problems: a child with no declared
 * field, no positive allowance, no observed run, or more agents than its allowance.
 */
function childAgents(contract, run, tier) {
  let total = 0;
  const problems = [];
  for (const child of run.children) {
    if (!child.resolved) continue;
    const field = contract.childBudget?.[bareName(child.name)];
    if (!field) { problems.push(`tier ${tier}: child ${child.name} has no childBudget, so its agents are not counted`); continue; }
    const allowance = child.input?.[field];
    if (!Number.isInteger(allowance) || allowance < 1) { problems.push(`tier ${tier}: child ${child.name} is given no ${field}, so its agents are not capped`); continue; }
    const seen = run.observed?.get(child);
    if (!seen) { problems.push(`tier ${tier}: child ${child.name} was not run, so its agents are not counted`); continue; }
    if (seen.problem) { problems.push(`tier ${tier}: child ${child.name}: ${seen.problem}`); continue; }
    if (seen.agents > allowance) problems.push(`tier ${tier}: child ${child.name} made ${seen.agents} agents, its ${field} was ${allowance}`);
    total += seen.agents;
  }
  return { total, problems };
}

/**
 * Invariants of one run set: the return shape (when the script finished), the tier cap, phases and profiles named by
 * the contract, every agent call typed, no missing fixture, and any error the script stopped with.
 */
export function traceProblems(contract, runs) {
  const out = [];
  const profiles = new Set(Object.values(contract.roles).map((r) => r.profile));
  // The (profile, phase) pairs the roles run in: an agent call must sit in a phase that its role lists.
  const rolePhases = new Set(Object.values(contract.roles).flatMap((r) => r.phases.map((p) => JSON.stringify([r.profile, p]))));
  for (const [tier, run] of Object.entries(runs)) {
    if (run.error !== null) {
      const reached = run.trace.map((e) => e.label ?? '(no label)');
      out.push(`tier ${tier}: the script stopped with an error: ${run.error}; labels reached: ${reached.length ? reached.join(', ') : 'none'}`);
    } else {
      for (const problem of valueProblems(contract.returns, run.result)) out.push(`tier ${tier} return: ${problem}`);
    }
    // Child-workflow events are recorded by the harness (run.childEvents), so an agent labelled `workflow:...` is counted.
    const direct = run.trace.filter((e) => !run.childEvents.has(e));
    for (const event of direct) {
      if (event.profile === null) out.push(`tier ${tier}: agent ${event.label ?? '(no label)'} has no agentType, so it is not a role of the contract`);
      else if (event.phase !== null && !rolePhases.has(JSON.stringify([event.profile, event.phase]))) {
        out.push(`tier ${tier}: agent ${event.label ?? '(no label)'} runs ${event.profile} in phase ${event.phase}, which no role of the contract lists`);
      }
    }
    const cap = contract.maxAgents?.[tier];
    if (cap !== undefined) {
      const { total: inChildren, problems } = childAgents(contract, run, tier);
      out.push(...problems);
      const total = direct.length + inChildren;
      if (total > cap) out.push(`tier ${tier}: ${total} agents (${direct.length} direct, ${inChildren} in child workflows), the cap is ${cap}`);
    }
    for (const event of run.trace) {
      if (event.profile !== null && !profiles.has(event.profile)) out.push(`tier ${tier}: profile ${event.profile} is not a role of the contract`);
      if (event.phase === null) {
        // A script with phase() titles places every call in one; an unplaced call would escape the phase check.
        if (contract.phases.length > 0) out.push(`tier ${tier}: ${event.label ?? '(no label)'} has no phase, but the script declares phases`);
      } else if (!contract.phases.includes(event.phase)) {
        out.push(`tier ${tier}: phase ${event.phase} is not a contract phase`);
      }
    }
    for (const gap of run.missing) out.push(`tier ${tier}: the fixture has no ${gap}`);
  }
  return out;
}

/**
 * Phases the contract lists that the script never enters: a declared stage with no `phase('<title>')` call and no agent
 * call placed there with a `phase: '<title>'` option. A phase may hold no agent call (review-changes' Report), so the
 * source is read, not the trace. A phase the script enters that is not in the contract is reported too.
 */
export function phaseProblems(contract, source) {
  const entered = [...source.matchAll(/(?:^\s*phase\(\s*|\bphase:\s*)(['"])(.*?)\1/gm)].map((match) => match[2]);
  return [
    ...contract.phases.filter((phase) => !entered.includes(phase)).map((phase) => `phase ${phase} is declared but the script never enters it (no phase('${phase}') call or phase: option)`),
    ...[...new Set(entered)].filter((phase) => !contract.phases.includes(phase)).map((phase) => `the script enters phase ${phase}, which is not a contract phase`),
  ];
}

/**
 * Full check of one orchestration: contract, fixture, invariants and the golden trace (or write it). Never throws: a
 * failure anywhere in the check is returned as a problem that names the orchestration, so the CLI moves on to the next.
 */
export async function checkOrchestration(root, name, { write = false } = {}) {
  const outcome = await settle(() => checkRun(root, name, { write }));
  return outcome.ok ? outcome.value : { name, written: false, problems: [`${name}: the check stopped: ${outcome.problem}`] };
}

async function checkRun(root, name, { write }) {
  const dir = join(root, 'orchestrations', name);
  const loaded = loadOrchestration(root, name);
  const { contract, fixture, source } = loaded;
  // The contract and the fixture are validated before any script runs: an invalid one is reported as it is, and its
  // script is never executed (a missing tiers field would otherwise surface as a stop inside the run).
  const early = contractProblems(contract, { name, source, root });
  if (early.length === 0) early.push(...fixtureProblems(fixture, contract));
  if (early.length > 0) return { name, written: false, problems: early };
  const { runs } = await runLoaded(root, loaded);
  const problems = [...traceProblems(contract, runs), ...phaseProblems(contract, source)];
  const traces = Object.fromEntries(Object.entries(runs).map(([tier, run]) => [tier, run.trace]));
  const goldenPath = join(dir, 'trace.golden.json');
  if (write) {
    if (problems.length === 0) writeFileSync(goldenPath, formatGolden(traces));
    return { name, written: problems.length === 0, problems };
  }
  if (!existsSync(goldenPath)) {
    problems.push('trace.golden.json is missing (run node scripts/workflow-trace.mjs --write ' + name + ')');
  } else {
    const golden = readJson(goldenPath);
    for (const tier of Object.keys(golden)) if (!contract.tiers.includes(Number(tier))) problems.push(`golden tier ${tier} is not a contract tier`);
    for (const tier of contract.tiers) {
      const want = golden[tier];
      if (!want) { problems.push(`golden has no tier ${tier}`); continue; }
      const got = traces[tier];
      const n = Math.max(want.length, got.length);
      for (let i = 0; i < n; i++) {
        const a = want[i] ? canonical(want[i]) : '(none)';
        const b = got[i] ? canonical(got[i]) : '(none)';
        if (a !== b) {
          problems.push(`tier ${tier} event ${i + 1} differs from the golden trace:\n    golden: ${a}\n    now:    ${b}`);
          break;
        }
      }
    }
  }
  return { name, written: false, problems };
}

export { canonical };
