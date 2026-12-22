import { isObject, err, ok } from '../result.mjs';
import { isId } from './files.mjs';
import { isNodeId } from './pool-shape.mjs';

const MAX_LEDGER_ENTRIES = 512;
const SCOPES = ['all', 'feature', 'maintenance', 'security-boundary'];
const isBool = (value) => typeof value === 'boolean';
const isPercent = (value) => Number.isFinite(value) && value >= 0 && value <= 100;
const POLICY_TYPES = {
  'pool.keepAtCap': isBool,
  'pool.ciWaitHoldsSlot': isBool,
  'pool.prsBeforeFeatures': isBool,
  'pool.featuresAfter': isNodeId,
  'usage.claudeImplementerMaxPct': isPercent,
  'local.requireLocks': (value) => Array.isArray(value) && value.length <= 16 &&
    value.every(isId) && new Set(value).size === value.length,
  'local.environment': isId,
};

function links(entry) {
  const overrides = entry.overrides ?? [];
  if (!Array.isArray(overrides) || overrides.length > 16 || !overrides.every(isId)) return null;
  if (entry.supersedes != null && !isId(entry.supersedes)) return null;
  return { supersedes: entry.supersedes ?? null, overrides };
}

/** Resolve append order and supersession without consulting rule text or quotes. */
export function activePoolLedger(entries) {
  const active = entries.filter((entry) => entry.active !== false);
  if (active.length > MAX_LEDGER_ENTRIES) return err('over limit');
  const seen = new Map();
  const superseded = new Set();
  for (const entry of entries) {
    if (!isId(entry.id) || seen.has(entry.id)) return err('invalid ledger');
    // Inactive rows carry no effect, but a later decision may still name one to correct or revive it.
    if (entry.active === false) {
      seen.set(entry.id, entry);
      continue;
    }
    const refs = links(entry);
    if (refs === null) return err('invalid ledger');
    const { supersedes, overrides } = refs;
    if (supersedes !== null) {
      const prior = seen.get(supersedes);
      if (!prior || prior.kind !== entry.kind || superseded.has(supersedes)) return err('invalid ledger');
      superseded.add(supersedes);
    }
    if (overrides.some((id) => !seen.has(id) || seen.get(id).kind !== entry.kind)) return err('invalid ledger');
    seen.set(entry.id, entry);
  }
  return ok(active.filter((entry) => !superseded.has(entry.id)));
}

const canAffectPool = (key) => /^(pool|usage|local)\./.test(key);

function declaredRules(entry, accepts) {
  if (!Object.hasOwn(entry, 'policy')) return [];
  if (!isObject(entry.policy)) return [['pool.invalid', null]];
  return Object.entries(entry.policy).filter(([key]) => accepts(key));
}

function scopeMatches(scope, candidate) {
  if (scope === undefined || scope === 'all') return true;
  return scope === candidate?.class || (scope === 'security-boundary' && candidate?.security === true);
}

/** Resolve applicable active owner claims for one policy schema. Ambiguous effects require a decision. */
export function scopedPolicy(entries, candidate, { accepts, types }) {
  const active = entries.map((entry) => ({ entry, rules: declaredRules(entry, accepts) })).filter(({ rules }) => rules.length);
  const unknownScope = active.some(({ entry }) => entry.scope !== undefined && !SCOPES.includes(entry.scope));
  if (unknownScope) return err('policy');

  const relevant = active.filter(({ entry }) => scopeMatches(entry.scope, candidate));
  const claims = new Map();
  for (const { entry, rules } of relevant) {
    if (entry.kind !== 'owner') return err('policy');
    for (const [key, value] of rules) {
      if (!Object.hasOwn(types, key) || !types[key](value)) return err('policy');
      const owners = claims.get(key) ?? [];
      claims.set(key, [...owners, { id: entry.id, value, overrides: entry.overrides ?? [] }]);
    }
  }
  const resolved = new Map();
  for (const [key, owners] of claims) {
    const overridden = new Set(owners.flatMap(({ overrides }) => overrides));
    const remaining = owners.filter(({ id }) => !overridden.has(id));
    const values = new Set(remaining.map(({ value }) => JSON.stringify(value)));
    if (values.size !== 1) return err('policy');
    resolved.set(key, remaining[0].value);
  }
  return ok(resolved);
}

/** Read the applicable pool policy without interpreting unrelated policy fields. */
export function poolPolicy(entries, candidate = null) {
  return scopedPolicy(entries, candidate, { accepts: canAffectPool, types: POLICY_TYPES });
}

/** Only a globally applicable release rule and unanimous scoped rules can drop a slot. */
export function releasesCiSlot(entries) {
  const global = poolPolicy(entries);
  if (!global.ok || global.value.get('pool.ciWaitHoldsSlot') !== false) return false;
  return ['feature', 'maintenance'].every((type) => [false, true].every((security) => {
    const scoped = poolPolicy(entries, { class: type, security });
    return scoped.ok && scoped.value.get('pool.ciWaitHoldsSlot') === false;
  }));
}

/** Return a fixed proposal reason when current eligibility or its applicable owner policy is incomplete. */
export function assignmentBlocker(fact, pool, rules) {
  if (fact?.available !== true) return 'eligibility';
  if (fact.provider === 'claude') {
    const threshold = rules.get('usage.claudeImplementerMaxPct');
    if (threshold === undefined) return 'policy';
    if (pool.claudeUsagePct === null || pool.claudeUsagePct >= threshold) return 'eligibility';
  }
  if (fact.local === null) return null;
  const environment = rules.get('local.environment');
  const locks = rules.get('local.requireLocks');
  if (environment === undefined || locks === undefined) return 'policy';
  if (environment !== fact.local.environment || !locks.every((lock) => fact.local.locks.includes(lock))) {
    return 'eligibility';
  }
  return null;
}
