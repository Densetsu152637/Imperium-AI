import fs from 'node:fs';
import path from 'node:path';
import { dataDir } from './data-dir.mjs';

const SCHEMA = `
  CREATE TABLE IF NOT EXISTS writers (
    parent TEXT NOT NULL, profile TEXT NOT NULL, repo TEXT NOT NULL,
    call TEXT NOT NULL, agent TEXT NOT NULL DEFAULT '',
    phase TEXT NOT NULL CHECK (phase IN ('pending', 'active', 'resuming', 'stopped')),
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (parent, call)
  )
`;

function ensureSchema(db) {
  const columns = db.prepare('PRAGMA table_info(writers)').all();
  if (!columns.some(({ name }) => name === 'live_until')) {
    db.exec(SCHEMA);
    return;
  }
  // Preserve expired reservations and Imperium stop acknowledgements from the old registry.
  // Only the native stop callback established quiescence.
  db.exec(`
    ALTER TABLE writers RENAME TO writers_previous;
    ${SCHEMA};
    INSERT INTO writers
      SELECT parent, profile, repo, call, agent,
        CASE WHEN live_until = 0 AND profile <> 'aedile' THEN 'stopped'
             WHEN agent = '' THEN 'pending'
             ELSE 'active' END,
        0
      FROM writers_previous;
    DROP TABLE writers_previous;
  `);
}

/** Serialize admission, lifecycle updates and owner recovery across hook processes. */
export async function withWriterRegistry(env, operation) {
  const { DatabaseSync } = await import('node:sqlite');
  const directory = dataDir(env);
  fs.mkdirSync(directory, { recursive: true });
  const db = new DatabaseSync(path.join(directory, 'writer-registry.sqlite'));
  try {
    db.exec('PRAGMA busy_timeout = 2000; BEGIN IMMEDIATE');
    ensureSchema(db);
    const result = operation(db);
    db.exec('COMMIT');
    return result;
  } finally {
    db.close();
  }
}

export function reserve(db, { parent, profile, repo, call, cap, now }) {
  if (db.prepare('SELECT 1 FROM writers WHERE parent = ? AND call = ?').get(parent, call)) return null;
  // Claude's SubagentStart has no prompt or tool_use_id.
  if (profile !== 'aedile' && db.prepare(
    "SELECT 1 FROM writers WHERE parent = ? AND profile = ? AND phase = 'pending'"
  ).get(parent, profile)) return 'Another dispatch of this profile is unresolved. Check the writer registry.';
  const denied = atCapacity(db, repo, cap);
  if (denied) return denied;
  db.prepare("INSERT INTO writers (parent, profile, repo, call, phase, updated_at) VALUES (?, ?, ?, ?, 'pending', ?)")
    .run(parent, profile, repo, call, now);
  return null;
}

function atCapacity(db, repo, cap) {
  const { count } = db.prepare("SELECT count(*) AS count FROM writers WHERE repo = ? AND phase <> 'stopped'").get(repo);
  return count >= cap ? `Writer cap of ${cap} reached for ${repo}. Wait for a verified stop or check the writer registry.` : null;
}

export function bindWriter(db, { parent, profile, call, agent, now }) {
  const existing = db.prepare('SELECT 1 FROM writers WHERE parent = ? AND profile = ? AND agent = ?')
    .get(parent, profile, agent);
  if (existing) return;
  const keys = call ? ['call = ?', call] : ['profile = ?', profile];
  db.prepare(`UPDATE writers SET agent = ?, phase = 'active', updated_at = ?
    WHERE parent = ? AND ${keys[0]} AND phase = 'pending'`)
    .run(agent, now, parent, keys[1]);
}

export function stopWriter(db, { parent, agent, profile, now }) {
  db.prepare("UPDATE writers SET phase = 'stopped', updated_at = ? WHERE parent = ? AND agent = ? AND profile = ?")
    .run(now, parent, agent, profile);
}

export function releaseReservation(db, { parent, call, now, verifiedStop = false }) {
  db.prepare("DELETE FROM writers WHERE parent = ? AND call = ? AND phase = 'pending'")
    .run(parent, call);
  const eligible = verifiedStop ? "IN ('active', 'resuming')" : "= 'resuming'";
  db.prepare(`UPDATE writers SET phase = 'stopped', updated_at = ?
    WHERE parent = ? AND call = ? AND phase ${eligible}`)
    .run(now, parent, call);
}

export function resumeWriter(db, { parent, agent, call, cap, now, remote }) {
  const writer = remote
    ? db.prepare("SELECT * FROM writers WHERE agent = ? AND profile = 'aedile'").get(agent)
    : db.prepare("SELECT * FROM writers WHERE parent = ? AND agent = ? AND profile <> 'aedile'").get(parent, agent);
  if (writer?.phase === 'resuming') {
    if (writer.parent === parent && writer.call === call) return null;
    return 'This writer already has an unresolved resume. Wait for it to start or verify that it stopped.';
  }
  if (!writer || writer.phase !== 'stopped') return null;
  const denied = atCapacity(db, writer.repo, cap);
  if (denied) return denied;
  db.prepare("UPDATE writers SET phase = 'resuming', updated_at = ?, parent = ?, call = ? WHERE parent = ? AND call = ?")
    .run(now, parent, call, writer.parent, writer.call);
  return null;
}

export function confirmResume(db, { parent, agent, profile, call, now }) {
  db.prepare(`UPDATE writers SET phase = 'active', updated_at = ?
    WHERE parent = ? AND agent = ? AND profile = ? AND phase = 'resuming'
      AND (? = '' OR call = ?)`)
    .run(now, parent, agent, profile, call, call);
}

export function openReservations(db) {
  return db.prepare("SELECT * FROM writers WHERE phase <> 'stopped' ORDER BY repo, parent, call").all();
}
