import fs from 'node:fs';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { err, ok } from '../result.mjs';
import { fileError, readJson } from './files.mjs';
import { validSnapshot } from './records.mjs';

const SNAPSHOT_LIMIT_BYTES = 256 * 1024;

function directoryChain(data, session) {
  const sessionKey = createHash('sha256').update(session).digest('hex');
  const pursue = path.join(data, 'pursue');
  const checkins = path.join(pursue, 'check-ins');
  return [pursue, checkins, path.join(checkins, sessionKey)];
}

function snapshotDir({ data, session }, create) {
  try {
    if (create) fs.mkdirSync(data, { recursive: true, mode: 0o700 });
    for (const dir of directoryChain(data, session)) {
      if (create) {
        try {
          fs.mkdirSync(dir, { mode: 0o700 });
        } catch (error) {
          if (error.code !== 'EEXIST') return fileError(error);
        }
      }
      if (!fs.lstatSync(dir).isDirectory()) return err('unreadable');
    }
    return ok(directoryChain(data, session).at(-1));
  } catch (error) {
    return fileError(error);
  }
}

/** Read only the requested session's committed snapshot. */
export function loadSnapshot(input) {
  const dir = snapshotDir(input, false);
  if (!dir.ok) return dir;
  const snapshot = readJson(path.join(dir.value, 'state.json'), SNAPSHOT_LIMIT_BYTES);
  if (!snapshot.ok) return snapshot;
  return validSnapshot(snapshot.value.value, input.session) ? ok(snapshot.value.value) : err('invalid snapshot');
}

function commitSnapshot(dir, lock, snapshot) {
  const text = JSON.stringify(snapshot) + '\n';
  if (Buffer.byteLength(text) > SNAPSHOT_LIMIT_BYTES) return err('over limit');
  const staged = path.join(lock, 'staged.json');
  try {
    fs.writeFileSync(staged, text, { flag: 'wx', mode: 0o600 });
    fs.renameSync(staged, path.join(dir, 'state.json'));
    return ok(snapshot);
  } catch (error) {
    return fileError(error);
  }
}

/** Serialize collection before observations start and publish only a complete snapshot by rename. */
export async function updateSnapshot(input, collect) {
  const dir = snapshotDir(input, true);
  if (!dir.ok) return dir;
  const lock = path.join(dir.value, 'collector.lock');
  try {
    fs.mkdirSync(lock, { mode: 0o700 });
  } catch (error) {
    return error.code === 'EEXIST' ? err('collector busy') : fileError(error);
  }
  let outcome;
  try {
    const snapshot = await collect();
    outcome = validSnapshot(snapshot, input.session)
      ? commitSnapshot(dir.value, lock, snapshot)
      : err('invalid snapshot');
  } catch {
    outcome = err('collection failed');
  } finally {
    try {
      fs.rmSync(path.join(lock, 'staged.json'), { force: true });
      fs.rmdirSync(lock);
    } catch {
      outcome = err('collector lock cleanup failed');
    }
  }
  return outcome;
}
