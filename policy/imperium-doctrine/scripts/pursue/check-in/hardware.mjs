import path from 'node:path';
import { err, isObject, ok } from '../result.mjs';
import { entriesOf, isId, isTimestamp, MAX_ROWS, observed, readJson } from './files.mjs';

const LEASE_HEARTBEAT_MS = 120_000;
const LEASE_KINDS = ['background', 'command', 'external', 'reservation', 'tool'];
const RECORD_MAX_BYTES = 8192;

function leaseOf(record, session, now, requireCurrent) {
  if (record?.v !== 2) return err('unsupported record');
  if (!isId(record.sessionId) || typeof record.agentId !== 'string') return err('invalid data');
  if (record.sessionId !== session) return ok(null);
  if (!isTimestamp(record.heartbeatAt) || !isObject(record.amounts) || !LEASE_KINDS.includes(record.kind)) return err('invalid data');
  const amounts = Object.entries(record.amounts);
  if (amounts.length === 0 || amounts.length > MAX_ROWS ||
      amounts.some(([id, amount]) => !isId(id) || !Number.isFinite(amount) || amount <= 0)) return err('invalid data');
  const stale = Math.abs(now - record.heartbeatAt) > LEASE_HEARTBEAT_MS ||
    (requireCurrent && record.heartbeatAt > now);
  if (record.kind === 'reservation' && !isTimestamp(record.reservedUntil)) return err('invalid data');
  if (record.kind === 'reservation' && (stale || record.reservedUntil <= now)) return ok(null);
  return ok({ status: stale ? 'stale heartbeat' : record.kind === 'reservation' ? 'reserved' : 'held', resources: amounts.map(([id]) => id) });
}

function collectRecords(dir, pickFile, project, now) {
  const entries = entriesOf(dir);
  if (!entries.ok) return entries;
  const candidates = entries.value.map((entry) => pickFile(dir, entry));
  const badPath = candidates.find((entry) => !entry.ok);
  if (badPath) return badPath;
  const files = candidates.map((entry) => entry.value).filter(Boolean);
  if (files.length > MAX_ROWS) return err('over limit');
  const rows = [];
  for (const file of files) {
    const record = readJson(file, RECORD_MAX_BYTES);
    if (!record.ok) return record;
    const row = project(record.value.value);
    if (!row.ok) return row;
    if (row.value !== null) rows.push(row.value);
  }
  return observed(rows, now);
}

/** Look up Hardware Lock v2 leases by their explicit sessionId field. */
export function readLeases({ hardwareRoot, session, requireCurrent = false }, now) {
  if (!hardwareRoot) return err('no input');
  return collectRecords(path.join(hardwareRoot, 'v2', 'leases'), (dir, entry) => {
    if (entry.isSymbolicLink()) return err('unreadable');
    return ok(entry.isDirectory() ? path.join(dir, entry.name, 'lease.json') : null);
  }, (record) => leaseOf(record, session, now, requireCurrent), now);
}

function waiterOf(record, session, now) {
  if (!isId(record?.sessionId)) return err('invalid data');
  if (record.sessionId !== session) return ok(null);
  if (!isTimestamp(record.heartbeatAt) || !Array.isArray(record.resources) ||
      record.resources.length === 0 || record.resources.length > MAX_ROWS ||
      !record.resources.every(isId)) return err('invalid data');
  return ok(Math.abs(now - record.heartbeatAt) <= LEASE_HEARTBEAT_MS ? record.resources : null);
}

/** Look up queue records for this session using their embedded owner. */
export function readWaiters({ hardwareRoot, session }, now) {
  if (!hardwareRoot) return err('no input');
  return collectRecords(path.join(hardwareRoot, 'waiters'), (dir, entry) => {
    return ok(entry.name.endsWith('.json') ? path.join(dir, entry.name) : null);
  }, (record) => waiterOf(record, session, now), now);
}
