import { isHeadSha, isGitHubId, QUEUE_QUERY_LIMIT } from './backlog-runs.mjs';
import { isId, isTimestamp } from './files.mjs';

/** Maximum age of observations used to prepare or show proposals. */
export const BACKLOG_ADVICE_MAX_AGE_MS = 120_000;

const OS = ['linux', 'windows', 'macos'];
const QUEUE_REASONS = ['runner capacity', 'concurrency', 'approval'];
const LOCAL_KINDS = ['script build', 'script test', 'GPU model'];
const MAX_LIST = 16;

/** Validate a non-empty, bounded list of unique check identifiers. */
function validChecks(value) {
  return Array.isArray(value) && value.length > 0 && value.length <= MAX_LIST && value.every(isId) &&
    new Set(value).size === value.length;
}

function validJobFamilies(value) {
  return Array.isArray(value) && value.length > 0 && value.length <= MAX_LIST &&
    value.every((job) => isId(job?.family) && validOs(job.plannedOs) && validOs(job.requiredOs)) &&
    new Set(value.map(({ family }) => family)).size === value.length;
}

/** Validate a bounded list of supported operating systems. */
export function validOs(value) {
  return Array.isArray(value) && value.length <= OS.length &&
    value.every((os) => OS.includes(os)) && new Set(value).size === value.length;
}

/** Validate a bounded lock resource list from typed policy. */
export function validLocks(value) {
  return Array.isArray(value) && value.length <= MAX_LIST && value.every(isId) &&
    new Set(value).size === value.length;
}

function validReplacement(value, run) {
  return isGitHubId(value?.id) && value.id !== run.id && value.workflow === run.workflow &&
    isGitHubId(value.number) && value.number > run.number && isHeadSha(value.sha) &&
    value.sha.toLowerCase() !== run.sha.toLowerCase() && value.coversRequiredChecks === true;
}

function validLocalFact(value) {
  return LOCAL_KINDS.includes(value?.kind) && isId(value.environment) && typeof value.authorized === 'boolean' &&
    validChecks(value.checks);
}

function validCoverageFact(run) {
  return ['feature', 'maintenance'].includes(run.changeClass) && typeof run.securityBoundary === 'boolean' &&
    typeof run.promotion === 'boolean' && typeof run.affectedOnly === 'boolean' &&
    typeof run.affectedOnlySafe === 'boolean' && validJobFamilies(run.jobFamilies);
}

function validFact(run) {
  return isGitHubId(run?.id) && isGitHubId(run.workflow) && isGitHubId(run.number) && isHeadSha(run.sha) &&
    validCoverageFact(run) && (run.queueReason === undefined || QUEUE_REASONS.includes(run.queueReason)) &&
    (run.replacement === undefined || validReplacement(run.replacement, run)) &&
    (run.local === undefined || validLocalFact(run.local));
}

/** Validate root-supplied, session-scoped, typed queue context. */
export function validBacklogFacts(value, session) {
  return value?.schema === 'doctrine-pursue-backlog/1' && value.session === session &&
    isTimestamp(value.observedAt) && (value.hostedOnly === undefined || typeof value.hostedOnly === 'boolean') &&
    Array.isArray(value.runs) && value.runs.length <= QUEUE_QUERY_LIMIT &&
    value.runs.every(validFact) && new Set(value.runs.map(({ id }) => id)).size === value.runs.length;
}

function validLocalAdvice(value) {
  return LOCAL_KINDS.includes(value?.kind) && validLocks(value.locks) && validChecks(value.checks) &&
    typeof value.waived === 'boolean' &&
    (value.kind === 'GPU model'
      ? !value.waived && ['gpu', 'vram'].every((lock) => value.locks.includes(lock))
      : !value.waived || value.locks.length === 0);
}

function validCoverageAdvice(value) {
  return ['unknown', 'keep OS coverage', 'integration'].includes(value.coverage) && validOs(value.requiredOs) &&
    typeof value.affectedOnly === 'boolean' && typeof value.proposeAffectedOnly === 'boolean' &&
    typeof value.deferMacos === 'boolean' && (value.replacement === null || isGitHubId(value.replacement)) &&
    (value.coverage === 'integration' || (!value.proposeAffectedOnly && !value.deferMacos && value.replacement === null)) &&
    (!value.deferMacos || !value.requiredOs.includes('macos')) &&
    !(value.affectedOnly && value.proposeAffectedOnly);
}

function validRunAdvice(value) {
  return isGitHubId(value?.id) && (value.reason === null || QUEUE_REASONS.includes(value.reason)) &&
    validCoverageAdvice(value) && ['unknown', 'hosted only', 'unauthorized', 'review'].includes(value.localState) &&
    (value.localState === 'review' ? validLocalAdvice(value.local) : value.local === null);
}

/** Validate the fixed, non-executable advisory data retained in a snapshot. */
export function validBacklogAdvice(value) {
  const { rows, unmatched } = value;
  return Array.isArray(rows) && rows.length <= QUEUE_QUERY_LIMIT &&
    Number.isSafeInteger(unmatched) && unmatched >= 0 && rows.length + unmatched <= QUEUE_QUERY_LIMIT &&
    rows.every(validRunAdvice) && new Set(rows.map(({ id }) => id)).size === rows.length;
}
