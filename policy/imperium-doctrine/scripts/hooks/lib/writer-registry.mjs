import fs from 'node:fs';
import path from 'node:path';
import { dataDir } from './data-dir.mjs';

const MINUTE = 60_000;
export const PENDING_MS = 2 * MINUTE;
export const LIVE_MS = 6 * 60 * MINUTE;
const REMEMBER_MS = 7 * 24 * 60 * MINUTE;

const SCHEMA = `
  CREATE TABLE IF NOT EXISTS writers (
    parent TEXT NOT NULL, profile TEXT NOT NULL, repo TEXT NOT NULL,
    call TEXT NOT NULL, agent TEXT NOT NULL DEFAULT '',
    live_until INTEGER NOT NULL, forget_after INTEGER NOT NULL,
    PRIMARY KEY (parent, call)
  )
`;

/** Serialize both admission and cleanup across concurrent hook processes. */
export async function withWriterRegistry(env, now, operation) {
  const { DatabaseSync } = await import('node:sqlite');
  const directory = dataDir(env);
  fs.mkdirSync(directory, { recursive: true });
  const db = new DatabaseSync(path.join(directory, 'writer-registry.sqlite'));
  try {
    db.exec('PRAGMA busy_timeout = 2000; BEGIN IMMEDIATE');
    db.exec(SCHEMA);
    db.prepare('DELETE FROM writers WHERE forget_after <= ?').run(now);
    const result = operation(db);
    db.exec('COMMIT');
    return result;
  } finally {
    // Closing rolls back any uncommitted changes.
    db.close();
  }
}

export function reserve(db, { parent, profile, repo, call, cap, now }) {
  if (db.prepare('SELECT 1 FROM writers WHERE parent = ? AND call = ?').get(parent, call)) return null;
  // Claude's SubagentStart has no prompt or tool_use_id. Allow only one
  // unbound dispatch per same profile and parent until its start is observed.
  if (profile !== 'aedile' && db.prepare(
    "SELECT 1 FROM writers WHERE parent = ? AND profile = ? AND agent = ''"
  ).get(parent, profile)) return 'Another dispatch of this profile is starting. Retry after it starts.';
  const denied = atCapacity(db, repo, cap, now);
  if (denied) return denied;
  const expiry = now + PENDING_MS;
  db.prepare('INSERT INTO writers (parent, profile, repo, call, live_until, forget_after) VALUES (?, ?, ?, ?, ?, ?)')
    .run(parent, profile, repo, call, expiry, expiry);
  return null;
}

function atCapacity(db, repo, cap, now) {
  const { count } = db.prepare('SELECT count(*) AS count FROM writers WHERE repo = ? AND live_until > ?').get(repo, now);
  return count >= cap ? `Writer cap of ${cap} reached for ${repo}. Wait for a writer to stop.` : null;
}

export function bindWriter(db, { parent, profile, call, agent, now }) {
  const existing = db.prepare('SELECT 1 FROM writers WHERE parent = ? AND profile = ? AND agent = ?')
    .get(parent, profile, agent);
  if (existing) return;
  const keys = call ? ['call = ?', call] : ['profile = ?', profile];
  db.prepare(`UPDATE writers SET agent = ?, live_until = ?, forget_after = ?
    WHERE parent = ? AND ${keys[0]} AND agent = ''`)
    .run(agent, now + LIVE_MS, now + REMEMBER_MS, parent, keys[1]);
}

export function stopWriter(db, { parent, agent, profile, now }) {
  db.prepare('UPDATE writers SET live_until = 0, forget_after = ? WHERE parent = ? AND agent = ? AND profile = ?')
    .run(now + REMEMBER_MS, parent, agent, profile);
}

export function cancelReservation(db, { parent, call }) {
  db.prepare("DELETE FROM writers WHERE parent = ? AND call = ? AND agent = ''").run(parent, call);
}

export function resumeWriter(db, { parent, agent, call, cap, now }) {
  const writer = db.prepare("SELECT * FROM writers WHERE parent = ? AND agent = ? AND profile <> 'aedile'")
    .get(parent, agent);
  if (!writer || writer.live_until > now) return null;
  const denied = atCapacity(db, writer.repo, cap, now);
  if (denied) return denied;
  db.prepare('UPDATE writers SET live_until = ?, forget_after = ?, call = ? WHERE parent = ? AND call = ?')
    .run(now + PENDING_MS, now + REMEMBER_MS, call, parent, writer.call);
  return null;
}

export function confirmResume(db, { parent, agent, profile, now }) {
  db.prepare('UPDATE writers SET live_until = ?, forget_after = ? WHERE parent = ? AND agent = ? AND profile = ? AND live_until > ?')
    .run(now + LIVE_MS, now + REMEMBER_MS, parent, agent, profile, now);
}
