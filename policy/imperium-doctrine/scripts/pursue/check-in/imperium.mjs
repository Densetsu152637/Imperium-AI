import { err } from '../result.mjs';
import { isId, MAX_ROWS, observed, readJson, timeOf } from './files.mjs';

import { IMPERIUM_STATUSES } from './records.mjs';

function readWorker(row, at) {
  if (!isId(row?.session_id) || !IMPERIUM_STATUSES.includes(row.status)) return null;
  if (row.archived !== undefined && typeof row.archived !== 'boolean') return null;
  const lastTurnAt = timeOf(row.last_turn_at);
  if (row.last_turn_at != null && (lastTurnAt === null || lastTurnAt > at)) return null;
  const count = row.pending_permission_count ?? null;
  if (count !== null && (!Number.isSafeInteger(count) || count < 0)) return null;
  return { id: row.session_id, status: row.status, at: lastTurnAt, pendingPermissions: count };
}

/** Read caller-selected Imperium session.list metadata and optional clock/count fields. */
export function readImperium({ imperiumJson }, now) {
  if (!imperiumJson) return err('no input');
  const input = readJson(imperiumJson);
  if (!input.ok) return input;
  const { value, at: modifiedAt } = input.value;
  const at = timeOf(value?.observed_at ?? modifiedAt);
  if (at === null || at > now || !Array.isArray(value?.sessions)) return err('invalid data');
  if (value.sessions.length > MAX_ROWS) return err('over limit');
  const workers = value.sessions.map((row) => readWorker(row, at));
  if (workers.some((worker) => worker === null) || new Set(workers.map((worker) => worker.id)).size !== workers.length) {
    return err('invalid data');
  }
  return observed(workers.filter((_, i) => value.sessions[i].archived !== true), at);
}
