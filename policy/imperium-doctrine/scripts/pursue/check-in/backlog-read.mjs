import { readOwnerOverrides } from '../../hooks/lib/owner-overrides.mjs';
import { err, tryCatch } from '../result.mjs';
import { isId, observed, readJson } from './files.mjs';
import { readDecisionLedger } from './pool-read.mjs';
import { scopedPolicy } from './pool-policy.mjs';
import { BACKLOG_ADVICE_MAX_AGE_MS, validBacklogFacts, validLocks, validOs } from './backlog-shape.mjs';
import { isRepository } from './records.mjs';

const isBoolean = (value) => typeof value === 'boolean';
const POLICY_TYPES = {
  'ci.affectedOnly': isBoolean,
  'ci.securityOs': (value) => validOs(value) && value.length > 0,
  'ci.experimentalOs': (value) => Number.isSafeInteger(value) && value >= 1 && value <= 3,
  'ci.macosOnlyOnPromotion': isBoolean,
  'local.environment': isId,
  'local.requireLocks': validLocks,
};

function rulesFor(ledger, { changeClass, securityBoundary }, namespace) {
  if (!ledger.ok) return null;
  const policy = scopedPolicy(ledger.value, { class: changeClass, security: securityBoundary }, {
    accepts: (key) => key.startsWith(namespace + '.'), types: POLICY_TYPES,
  });
  return policy.ok ? policy.value : null;
}

function localPlan(run, hostedOnly, ledger, overrides) {
  if (hostedOnly !== false) return { localState: 'hosted only', local: null };
  if (run.local?.authorized !== true) return { localState: 'unauthorized', local: null };
  const policy = rulesFor(ledger, run, 'local');
  const { kind, environment, checks } = run.local;
  const required = policy?.get('local.requireLocks');
  if (!overrides.ok || policy?.get('local.environment') !== environment || required === undefined ||
      (kind === 'GPU model' && !['gpu', 'vram'].every((lock) => required.includes(lock)))) {
    return { localState: 'unknown', local: null };
  }
  const waived = kind !== 'GPU model' && overrides.value.builds_use_hardware_lock === false;
  return { localState: 'review', local: { kind, checks, locks: waived ? [] : required, waived } };
}

// Each job family keeps its own coverage: another family's OS legs never stand in for it.
function familyAllowsDeferral({ plannedOs, requiredOs }, minimum) {
  const remaining = plannedOs.filter((os) => os !== 'macos');
  return requiredOs.every((os) => remaining.includes(os)) &&
    (!plannedOs.includes('macos') || remaining.length >= minimum);
}

function coveragePlan(run, policy) {
  const protectedRun = run.securityBoundary || run.promotion;
  const securityOs = run.securityBoundary ? ['linux', 'windows', ...(policy?.get('ci.securityOs') ?? [])] : [];
  const familyOs = run.jobFamilies.flatMap((job) => job.requiredOs);
  const requiredOs = [...new Set([...familyOs, ...securityOs])];
  const coverage = protectedRun ? 'keep OS coverage' : policy ? 'integration' : 'unknown';
  const integration = coverage === 'integration';
  return {
    coverage, requiredOs, affectedOnly: run.affectedOnly,
    proposeAffectedOnly: integration && !run.affectedOnly && run.affectedOnlySafe && policy.get('ci.affectedOnly') === true,
    deferMacos: integration && policy.get('ci.macosOnlyOnPromotion') === true &&
      run.jobFamilies.some((job) => job.plannedOs.includes('macos')) &&
      run.jobFamilies.every((job) => familyAllowsDeferral(job, policy.get('ci.experimentalOs') ?? 1)),
    replacement: integration ? run.replacement?.id ?? null : null,
  };
}

function sameRun(current, fact) {
  return current?.workflow === fact.workflow && current.number === fact.number && current.sha === fact.sha.toLowerCase();
}

function verifiedReplacement(fact, observedRuns) {
  const replacement = fact.replacement;
  if (replacement === undefined) return undefined;
  const observed = observedRuns.get(replacement.id);
  return observed === undefined || sameRun(observed, replacement) ? replacement : undefined;
}

/** Prepare fixed advisory records only when explicit facts match fresh GitHub queue evidence. */
export function readBacklogAdvice(input, env, queued, now) {
  const queuedValue = queued.value;
  if (!queuedValue?.queue || queuedValue.queue.invalid) return err('incomplete queue evidence');
  const file = readJson(input.backlogJson);
  if (!file.ok) return file;
  const facts = file.value.value;
  if (!validBacklogFacts(facts, input.session) || !isRepository(facts.repo)) return err('invalid data');
  if (facts.repo.toLowerCase() !== queuedValue.repo.toLowerCase()) return err('queue scope changed');
  const oldestObservation = Math.min(facts.observedAt, queued.at);
  if (facts.observedAt > now || queued.at > now || now - oldestObservation > BACKLOG_ADVICE_MAX_AGE_MS) {
    return err('stale input');
  }
  const stateEnv = { ...env, DOCTRINE_DATA_DIR: input.data };
  const ledger = readDecisionLedger(stateEnv);
  const overrides = tryCatch(() => readOwnerOverrides(stateEnv));
  const observedRuns = new Map(queuedValue.queue.runs.map((run) => [run.id, run]));
  const rows = facts.runs.filter((fact) => sameRun(observedRuns.get(fact.id), fact)).map((fact) => ({
    id: fact.id, reason: fact.queueReason ?? null,
    ...coveragePlan({ ...fact, replacement: verifiedReplacement(fact, observedRuns) }, rulesFor(ledger, fact, 'ci')),
    ...localPlan(fact, facts.hostedOnly, ledger, overrides),
  }));
  return observed({ repo: queuedValue.repo, rows, unmatched: queuedValue.rows - rows.length }, oldestObservation);
}
