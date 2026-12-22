import { isId, isTimestamp, MAX_ROWS } from './files.mjs';
import { validBacklogThresholds, validQueue } from './backlog-runs.mjs';
import { validBacklogAdvice } from './backlog-shape.mjs';
import { validPoolSnapshot } from './pool-shape.mjs';

/** Current session.list status values. Only working indicates a turn is active. */
export const IMPERIUM_STATUSES = ['idle', 'working', 'needs_attention', 'paused', 'needs_model', 'watching', 'merged'];

/** Accept a single GitHub.com owner/repository identifier. */
export const isRepository = (value) => typeof value === 'string' &&
  /^[a-z\d](?:[a-z\d-]{0,38})\/[a-z\d_.-]{1,100}$/i.test(value) && !/\/\.{1,2}$/.test(value);

/** Factual sources in report order. Each observation keeps its own clock. */
export const SOURCE_LABELS = {
  goal: 'Goal',
  pulls: 'GitHub pull requests',
  queued: 'GitHub queued runs',
  inProgress: 'GitHub runs in progress',
  leaves: 'Leaf reports',
  claude: 'Claude subagent transcripts',
  claudeLive: 'Claude live-worker list',
  imperium: 'Imperium sessions',
  leases: 'Hardware Lock v2 leases',
  waiters: 'Hardware Lock waiters',
  pool: 'Worker pool',
};

const REASONS = [
  'changed while reading', 'invalid data', 'missing', 'no input', 'over limit', 'stale input', 'timed out',
  'tool failed', 'tool unavailable', 'unreadable', 'unsupported record',
  'active goal unavailable', 'incomplete pool evidence', 'incomplete worker and PR evidence', 'invalid ledger',
  'invalid question queue', 'ledger missing', 'overrides unavailable', 'plan unavailable', 'plan revision changed',
  'question queue missing', 'incomplete queue evidence', 'queue scope changed',
];

const isCount = (n) => Number.isSafeInteger(n) && n >= 0;
const listOf = (value, predicate) => Array.isArray(value) && value.length <= MAX_ROWS && value.every(predicate);
const timestampBy = (at, end) => isTimestamp(at) && at <= end;
const resourcesOf = (value) => listOf(value, isId);

function isGoal(value, now) {
  return isId(value?.id) && ['done', 'not done', 'not run', 'goal changed'].includes(value.verdict) &&
    listOf(value.checks, (row) => isId(row?.id) && (value.verdict === 'not run'
      ? row.pass === null && row.at === null
      : typeof row.pass === 'boolean' && timestampBy(row.at, now)));
}

function pullRow(row) {
  return isCount(row?.number) && row.number > 0 && typeof row.draft === 'boolean' &&
    ['CONFLICTING', 'MERGEABLE', 'UNKNOWN'].includes(row.mergeable) &&
    ['green', 'red', 'pending', 'unknown', 'no checks'].includes(row.ci);
}

function leafRow(row) {
  return isId(row?.id) && ['ready for review', 'blocked', 'invalid', 'unknown'].includes(row.status) &&
    (row.open === null || isCount(row.open));
}

function imperiumRow(row, now) {
  return isId(row?.id) && IMPERIUM_STATUSES.includes(row.status) &&
    (row.at === null || timestampBy(row.at, now)) &&
    (row.pendingPermissions === null || isCount(row.pendingPermissions));
}

const RUNS = (value) => isRepository(value?.repo) && isCount(value.rows) && value.rows <= MAX_ROWS;
const VALIDATORS = {
  goal: isGoal,
  pulls: (value) => isRepository(value?.repo) && listOf(value.rows, pullRow),
  queued: (value, at) => isRepository(value?.repo) && validQueue(value, at),
  backlog: (value) => isRepository(value?.repo) && validBacklogAdvice(value),
  inProgress: RUNS,
  leaves: (value) => listOf(value, leafRow),
  claude: (value, now) => listOf(value, (row) => isId(row?.id) && (row.at === null || timestampBy(row.at, now))),
  claudeLive: (value) => listOf(value, isId) && new Set(value).size === value.length,
  imperium: (value, now) => listOf(value, (row) => imperiumRow(row, now)),
  leases: (value) => listOf(value, (row) => ['held', 'reserved', 'stale heartbeat'].includes(row?.status) && resourcesOf(row.resources)),
  waiters: (value) => listOf(value, resourcesOf),
  pool: validPoolSnapshot,
};

/** Convert a source result to a persisted envelope. Only fixed error reasons may leave the reader. */
export function sourceRecord(result, at) {
  if (result.ok) return { at: result.value.at, value: result.value.value };
  return { at, reason: REASONS.includes(result.error) ? result.error : 'unreadable' };
}

/** Treat absent newer source fields in an earlier snapshot as missing evidence. */
export function sectionOf(snapshot, key) {
  const section = snapshot.sources[key];
  if (['claudeLive', 'pool', 'backlog'].includes(key) && section === undefined) return { at: snapshot.at, reason: 'no input' };
  if (key === 'pool' && section?.value?.followUps === undefined && Array.isArray(section?.value?.reuse)) {
    return { at: section.at, reason: 'unsupported record' };
  }
  return section;
}

/** Check the snapshot identity, schema, clocks and every rendered value before display. */
export function validSnapshot(value, session) {
  if (value?.schema !== 'doctrine-pursue-checkin/1' || value.session !== session ||
      !isTimestamp(value.at) || !isCount(value.silentAfterMin) || value.silentAfterMin < 1 ||
      value.silentAfterMin > 1440 || !value.sources ||
      (value.backlogThresholds !== undefined && !validBacklogThresholds(value.backlogThresholds))) return false;
  return Object.entries(VALIDATORS).every(([key, validate]) => {
    const source = sectionOf(value, key);
    if (!timestampBy(source?.at, value.at)) return false;
    return Object.hasOwn(source, 'reason')
      ? !Object.hasOwn(source, 'value') && REASONS.includes(source.reason)
      : validate(source.value, source.at);
  });
}
