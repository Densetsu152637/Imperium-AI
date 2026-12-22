import { MAX_ROWS, isTimestamp, timeOf } from './files.mjs';
import { err, ok } from '../result.mjs';

/** Defaults used when a historical snapshot has no backlog settings. */
export const BACKLOG_DEFAULTS = { queued: 10, minutes: 30 };

/** The extra row establishes a lower bound when a GitHub query hits its limit. */
export const QUEUE_QUERY_LIMIT = MAX_ROWS + 1;

/** A count threshold above this could never be exceeded by an observable queue. */
export const BACKLOG_QUEUED_MAX = MAX_ROWS;

/** Test a stable numeric GitHub identifier. */
export const isGitHubId = (value) => Number.isSafeInteger(value) && value > 0;

/** Test the full commit identity supplied by GitHub. */
export const isHeadSha = (value) => typeof value === 'string' && /^[a-f0-9]{40}$/i.test(value);

function runOf(row, at) {
  const created = timeOf(row.createdAt);
  return {
    id: row.databaseId,
    workflow: isGitHubId(row.workflowDatabaseId) ? row.workflowDatabaseId : null,
    number: isGitHubId(row.number) ? row.number : null,
    sha: isHeadSha(row.headSha) ? row.headSha.toLowerCase() : null,
    created: created !== null && created <= at ? created : null,
  };
}

/** Normalize a bounded queued-run list without copying display names, URLs or raw errors. */
export function queuedRuns(rows, at, incomplete = false) {
  if (!Array.isArray(rows)) return err('invalid data');
  if (rows.length > QUEUE_QUERY_LIMIT) return err('over limit');
  const runs = new Map();
  let invalid = false;
  for (const row of rows) {
    if (row?.status !== 'queued' || !isGitHubId(row.databaseId) || runs.has(row.databaseId)) {
      invalid = true;
      continue;
    }
    runs.set(row.databaseId, runOf(row, at));
  }
  return ok({
    rows: runs.size,
    queue: { runs: [...runs.values()], limited: rows.length === QUEUE_QUERY_LIMIT, invalid, incomplete },
  });
}

function validRun(run, at) {
  return isGitHubId(run?.id) && (run.workflow === null || isGitHubId(run.workflow)) &&
    (run.number === null || isGitHubId(run.number)) && (run.sha === null || isHeadSha(run.sha)) &&
    (run.created === null || (isTimestamp(run.created) && run.created <= at));
}

/** Validate normalized run evidence on every report load. */
export function validQueue({ rows, queue }, at) {
  if (queue === undefined) return Number.isSafeInteger(rows) && rows >= 0 && rows <= MAX_ROWS;
  const { runs, limited, invalid, incomplete } = queue ?? {};
  return Array.isArray(runs) && runs.length <= QUEUE_QUERY_LIMIT && rows === runs.length &&
    typeof limited === 'boolean' && typeof invalid === 'boolean' && typeof incomplete === 'boolean' &&
    (limited || rows <= MAX_ROWS) && (invalid || !limited || rows === QUEUE_QUERY_LIMIT) &&
    runs.every((run) => validRun(run, at)) && new Set(runs.map(({ id }) => id)).size === runs.length;
}

/** Check configurable thresholds before using the persisted settings. */
export function validBacklogThresholds(value) {
  return isGitHubId(value?.queued) && value.queued <= BACKLOG_QUEUED_MAX &&
    isGitHubId(value.minutes) && value.minutes <= 1440;
}
