import { isDeepStrictEqual } from 'node:util';
import { localPath, readBytes } from './check-in/files.mjs';
import { appendLedger, MAX_HISTORICAL_SEED_BYTES, readLedgerSnapshot, withLedgerLock } from './ledger.mjs';
import { andThen, err, isObject, isText, ok, parseJson, tryCatch } from './result.mjs';

const SEED_SCHEMA = 'doctrine-ledger-seed/1';
const IDS = Array.from({ length: 16 }, (_, index) => 'D-OWN-' + String(index + 1).padStart(3, '0'));
const COMMON = ['id', 'date', 'kind', 'topic', 'rule', 'quote', 'quoteVerbatim', 'source', 'supersedes', 'active'];
const OVERRIDES = new Map([
  ['D-OWN-002', 'implementers_per_repo'],
  ['D-OWN-013', 'builds_use_hardware_lock'],
  ['D-OWN-014', 'root_edits_code'],
]);
const SCOPED = 'D-OWN-006';
const boolean = (value) => typeof value === 'boolean';
const textList = (value) => Array.isArray(value) && value.every(isText);
const count = (value) => Number.isSafeInteger(value) && value >= 0 && !Object.is(value, -0);
const POLICY_FIELDS = new Map([
  ['D-OWN-001', { 'merge.gate': isText }],
  ['D-OWN-003', { 'pool.keepAtCap': boolean, 'pool.ciWaitHoldsSlot': boolean }],
  ['D-OWN-004', { 'usage.claudeImplementerMaxPct': (value) => count(value) && value <= 100 }],
  ['D-OWN-005', { 'local.requireLocks': textList, 'local.environment': isText }],
  [SCOPED, { 'ci.securityOs': textList }],
  ['D-OWN-007', { 'ci.experimentalOs': count, 'ci.macosOnlyOnPromotion': boolean }],
  ['D-OWN-008', { 'release.allow': isText }],
  ['D-OWN-010', { 'pool.prsBeforeFeatures': boolean }],
  ['D-OWN-012', { 'guards.failClosed': boolean }],
  ['D-OWN-015', { 'pool.featuresAfter': isText }],
]);

function exactFields(value, keys) {
  return isObject(value) && Object.keys(value).length === keys.length && keys.every((key) => Object.hasOwn(value, key));
}

function validDate(value) {
  if (typeof value !== 'string' || !/^\d{4}-\d{2}-\d{2}$/.test(value)) return false;
  const date = new Date(value + 'T00:00:00.000Z');
  return Number.isFinite(date.getTime()) && date.toISOString().slice(0, 10) === value;
}

function validCommon(entry) {
  return entry.active === false && entry.kind === 'owner' && entry.supersedes === null &&
    validDate(entry.date) && [entry.topic, entry.rule, entry.source].every(isText) &&
    typeof entry.quote === 'string' && boolean(entry.quoteVerbatim);
}

function validSecurityScope(entry) {
  return entry.scope === 'security-boundary' && Array.isArray(entry.overrides) &&
    entry.overrides.length === 1 && entry.overrides[0] === 'D-OWN-007';
}

function validRow(entry) {
  if (!isObject(entry) || !IDS.includes(entry.id) || !validCommon(entry)) return false;
  const override = OVERRIDES.get(entry.id);
  if (override !== undefined) return exactFields(entry, [...COMMON, 'override']) && entry.override === override;
  const policy = POLICY_FIELDS.get(entry.id);
  if (policy === undefined) return exactFields(entry, COMMON);
  const scopeFields = entry.id === SCOPED ? ['scope', 'overrides'] : [];
  if (!exactFields(entry, [...COMMON, 'policy', ...scopeFields])) return false;
  if (entry.id === SCOPED && !validSecurityScope(entry)) return false;
  return exactFields(entry.policy, Object.keys(policy)) &&
    Object.entries(policy).every(([key, validate]) => validate(entry.policy[key]));
}

function parseSeed(text) {
  const parsed = parseJson(text);
  if (!parsed.ok) return err('invalid historical seed JSON');
  const envelope = parsed.value;
  if (!exactFields(envelope, ['schema', 'mode', 'entries']) || envelope.schema !== SEED_SCHEMA ||
      envelope.mode !== 'historical' || !Array.isArray(envelope.entries) || envelope.entries.length !== IDS.length) {
    return err('seed must contain one historical batch of 16 entries');
  }
  const seen = new Set();
  for (const [index, entry] of envelope.entries.entries()) {
    if (!validRow(entry) || seen.has(entry.id)) return err(`invalid historical seed entry at row ${index + 1}`);
    seen.add(entry.id);
  }
  return ok(envelope.entries);
}

function importBatch(env, entries, snapshot) {
  const existing = new Map(snapshot.entries.map((entry) => [entry.id, entry]));
  const pending = [];
  for (const entry of entries) {
    const prior = existing.get(entry.id);
    if (prior === undefined) pending.push(entry);
    else if (!isDeepStrictEqual(prior, entry)) return err(`historical seed conflicts with ledger ID ${entry.id}`);
  }
  return andThen(appendLedger(env, snapshot, pending), () => ok(pending.length));
}

function seedLedger(file, env) {
  const absolute = localPath(file);
  if (absolute === null) return err('ledger seed needs --file <absolute local path>');
  const source = readBytes(absolute, MAX_HISTORICAL_SEED_BYTES);
  const decoded = andThen(source, ({ bytes }) => tryCatch(() => new TextDecoder('utf-8', { fatal: true }).decode(bytes)));
  if (!decoded.ok) return err('cannot read historical seed as bounded UTF-8');
  return andThen(parseSeed(decoded.value), (entries) => withLedgerLock(env, () =>
    andThen(readLedgerSnapshot(env), (snapshot) => importBatch(env, entries, snapshot))));
}

/** Run the private historical import with the same bounded output on each CLI. */
export function runSeed(file, env) {
  const result = seedLedger(file, env);
  return result.ok
    ? { code: 0, out: `historical entries added: ${result.value}` }
    : { code: 2, out: `error: ${result.error}` };
}
