import fs from 'node:fs';
import path from 'node:path';
import { readyNodes } from '../../plan/graph.mjs';
import { loadPlan, planPaths, planRevision, withLock } from '../../plan/store.mjs';
import { err, ok } from '../result.mjs';
import { fileError, localPath } from './files.mjs';

const MAX_PLAN_ENTRIES = 2048;
const MAX_PLAN_FILE_BYTES = 128 * 1024;
const MAX_PLAN_BYTES = 16 * 1024 * 1024;
const LOCK_WAIT_MS = 150;

/** Does a canonical repo-relative reservation cover a path? */
export function coversPath(reserved, target) {
  return reserved === '.' || reserved === target || target.startsWith(reserved + '/');
}

function planFileBytes(file) {
  const entry = fs.lstatSync(file);
  if (!entry.isFile()) return err('unreadable');
  return entry.size <= MAX_PLAN_FILE_BYTES ? ok(entry.size) : err('over limit');
}

function boundedNodes(directory, bytes) {
  if (!fs.lstatSync(directory).isDirectory()) return err('unreadable');
  const stream = fs.opendirSync(directory);
  try {
    let total = bytes;
    let count = 0;
    for (let entry = stream.readSync(); entry; entry = stream.readSync()) {
      count += 1;
      if (count > MAX_PLAN_ENTRIES) return err('over limit');
      if (!entry.name.endsWith('.json')) continue;
      const size = planFileBytes(path.join(directory, entry.name));
      if (!size.ok) return size;
      total += size.value;
      if (total > MAX_PLAN_BYTES) return err('over limit');
    }
    return ok(total);
  } finally {
    stream.closeSync();
  }
}

function boundedPlan(directory) {
  const { plan, nodes } = planPaths(directory);
  const manifest = planFileBytes(plan);
  return manifest.ok ? boundedNodes(nodes, manifest.value) : manifest;
}

function loadPinned(directory, revision) {
  const bound = boundedPlan(directory);
  if (!bound.ok) return bound;
  const result = loadPlan(directory);
  if (!result.ok) return err('invalid data');
  const { plan, nodes } = result.value;
  if (planRevision(result.value) !== revision) return err('plan revision changed');
  return ok({ nodes, ready: new Set(readyNodes(plan, nodes).map(({ id }) => id)) });
}

/** Load the authorized directory under the plan lock, rejecting a changed revision or unbounded inputs. */
export function readPoolPlan({ directory, revision }) {
  const absolute = localPath(directory);
  try {
    if (!absolute || !fs.lstatSync(absolute).isDirectory()) return err('unreadable');
    const physical = fs.realpathSync(absolute);
    const result = withLock(physical, () => loadPinned(physical, revision), { lockWaitMs: LOCK_WAIT_MS });
    if (result.ok || ['invalid data', 'over limit', 'unreadable', 'plan revision changed'].includes(result.error)) return result;
    return err('plan unavailable');
  } catch (error) {
    return fileError(error);
  }
}

const sameSet = (left, right) => left.size === right.size && [...left].every((key) => right.has(key));

function plannedPath(value, context) {
  const split = /^([^:]+):(.*)$/.exec(value);
  if (!split) return context.defaultRepo ? { repo: context.defaultRepo, path: value } : null;
  const repo = context.repoFor(split[1]);
  return context.plannedRepos.has(repo) ? { repo, path: split[2] } : null;
}

/** Check exact plan repository coverage and scope reservations against the plan's declared path prefixes. */
export function matchesPlanWrites(node, candidate, aliases) {
  const repoFor = (value) => value.includes('/') ? value.toLowerCase() : (aliases.get(value.toLowerCase()) ?? null);
  const plannedRepos = new Set(node.repos.map(repoFor));
  const reservedRepos = new Set(candidate.writes.map(({ repo }) => repo));
  if (plannedRepos.has(null) || !sameSet(plannedRepos, reservedRepos)) return false;
  const context = { plannedRepos, defaultRepo: plannedRepos.size === 1 ? [...plannedRepos][0] : null, repoFor };
  const claims = node.paths.map((value) => plannedPath(value, context));
  if (claims.some((claim) => claim === null)) return false;
  return [...plannedRepos].every((repo) => {
    const reserved = candidate.writes.filter((write) => write.repo === repo);
    const paths = claims.filter((claim) => claim.repo === repo).map((claim) => claim.path.toLowerCase());
    if (!paths.length) return reserved.some((write) => write.path === '.');
    return paths.every((target) => {
      // A broad or noncanonical plan path needs a repository-wide reservation.
      const canonical = target.split('/').every((segment) => /^[a-z\d._-]+$/.test(segment) && !/^\.{1,2}$/.test(segment));
      return reserved.some((write) => write.path === '.' || (canonical && coversPath(write.path, target)));
    });
  });
}
