import path from 'node:path';
import { err, ok, pursueDir } from './result.mjs';
import { isId, isPathId, isTimestamp, localPath, readJson } from './check-in/files.mjs';
import { readLeases } from './check-in/hardware.mjs';
import { isNodeId, POOL_MAX_AGE_MS } from './check-in/pool-shape.mjs';

const MAX_EVIDENCE_BYTES = 4096;
const policyDir = (env) => path.join(pursueDir(env), 'policy');
export const isUsagePct = (n) => Number.isFinite(n) && n >= 0 && n <= 100;
export const isModel = (v) => typeof v === 'string' && /^[A-Za-z0-9][A-Za-z0-9._:/@-]{0,159}$/.test(v);

/** An optional account reading from the private state directory. Missing differs from malformed. */
export function readWeeklyUsage(env, now) {
  const result = readJson(path.join(policyDir(env), 'claude-usage.json'), MAX_EVIDENCE_BYTES);
  if (!result.ok) return result.error === 'missing' ? ok(null) : result;
  const value = result.value.value;
  if (value?.schema !== 'doctrine-pursue-usage/1' ||
      !isTimestamp(value.observedAt) || value.observedAt > now || !isUsagePct(value.percent)) {
    return err('invalid reading');
  }
  return ok(value);
}

function matchesCall(value, call) {
  return value?.schema === 'doctrine-pursue-dispatch/1' &&
    value.session === call.session && value.toolUseId === call.id && value.tool === call.tool;
}

function validWindow(value, now) {
  return isTimestamp(value.observedAt) && isTimestamp(value.expiresAt) &&
    value.observedAt <= now && value.expiresAt > now &&
    value.expiresAt - value.observedAt <= POOL_MAX_AGE_MS;
}

function matchesTarget(value, call) {
  if (!call.imperium) {
    return value.target === undefined && (call.model === undefined || value.model === call.model);
  }
  return isId(value.target?.environment) && (call.start
    ? value.target.session === null && call.environment === value.target.environment &&
      (call.model === undefined || value.model === call.model)
    : value.target.session === call.target);
}

export function dispatchPath(env, { session, id }) {
  return path.join(policyDir(env), session, id + '.json');
}

/** Read owner/host evidence for one exact invocation, never from its prompt or cwd. */
export function readDispatch(env, call, now) {
  if (!isPathId(call.session) || !isPathId(call.id)) return err('invalid hook call ID');
  const result = readJson(dispatchPath(env, call), MAX_EVIDENCE_BYTES);
  if (!result.ok) return result;
  const value = result.value.value;
  if (!matchesCall(value, call) || !validWindow(value, now) || !matchesTarget(value, call) ||
      !isNodeId(value.task) || !['feature', 'maintenance'].includes(value.class) ||
      typeof value.security !== 'boolean' || !isModel(value.model)) {
    return err('invalid or expired invocation evidence');
  }
  return ok(value);
}

/** Use the existing Hardware Lock reader and its held/expired distinction. */
export function heldResources(env, session, now) {
  const hardwareRoot = localPath(env.DOCTRINE_PURSUE_HARDWARE_ROOT);
  if (!hardwareRoot) return err('configure DOCTRINE_PURSUE_HARDWARE_ROOT');
  const result = readLeases({ hardwareRoot, session, requireCurrent: true }, now);
  if (!result.ok) return err('read the current session leases under DOCTRINE_PURSUE_HARDWARE_ROOT');
  return ok(new Set(result.value.value.filter(({ status }) => status === 'held').flatMap(({ resources }) => resources)));
}
