import fs from 'node:fs';
import path from 'node:path';
import { dataDir } from './data-dir.mjs';

const FOREGROUND_PROOF_COLUMNS = ['foreground_proof_eligible', 'foreground_completion_used'];
const proofColumn = (name) => `${name} INTEGER NOT NULL DEFAULT 0 CHECK (${name} IN (0, 1))`;
const SCHEMA = `
  CREATE TABLE IF NOT EXISTS writers (
    parent TEXT NOT NULL, profile TEXT NOT NULL, repo TEXT NOT NULL,
    call TEXT NOT NULL, agent TEXT NOT NULL DEFAULT '',
    phase TEXT NOT NULL CHECK (phase IN ('pending', 'active', 'resuming', 'stopped')),
    updated_at INTEGER NOT NULL,
    ${FOREGROUND_PROOF_COLUMNS.map(proofColumn).join(',\n    ')},
    PRIMARY KEY (parent, call)
  )
`;

function ensureSchema(db) {
  db.exec(SCHEMA);
  const columns = db.prepare('PRAGMA table_info(writers)').all();
  if (columns.some(({ name }) => name === 'live_until')) {
    migrateLegacyWriters(db);
  } else {
    for (const proofName of FOREGROUND_PROOF_COLUMNS) {
      if (!columns.some(({ name }) => name === proofName)) {
        db.exec(`ALTER TABLE writers ADD COLUMN ${proofColumn(proofName)}`);
      }
    }
  }
  db.exec(`
    CREATE TABLE IF NOT EXISTS writer_send_intents (
      parent TEXT NOT NULL, send_call TEXT NOT NULL, writer_call TEXT NOT NULL,
      PRIMARY KEY (parent, send_call, writer_call),
      FOREIGN KEY (parent, writer_call) REFERENCES writers (parent, call) ON DELETE CASCADE
    );
    CREATE INDEX IF NOT EXISTS writer_send_intents_by_writer ON writer_send_intents (parent, writer_call);
  `);
}

function migrateLegacyWriters(db) {
  // Preserve expired reservations and Imperium stop acknowledgements from the old registry.
  // Only the native stop callback established quiescence.
  db.exec(`
    ALTER TABLE writers RENAME TO writers_previous;
    ${SCHEMA};
    INSERT INTO writers (parent, profile, repo, call, agent, phase, updated_at)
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
    db.exec('PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 2000; BEGIN IMMEDIATE');
    ensureSchema(db);
    const result = operation(db);
    db.exec('COMMIT');
    return result;
  } finally {
    db.close();
  }
}

/** Reserve capacity and record whether this dispatch can supply foreground completion proof. */
export function reserve(db, { parent, profile, repo, call, cap, now, foregroundProofEligible = false }) {
  if (db.prepare('SELECT 1 FROM writers WHERE parent = ? AND call = ?').get(parent, call)) return null;
  // Claude's SubagentStart has no prompt or tool_use_id.
  if (profile !== 'aedile' && db.prepare(
    "SELECT 1 FROM writers WHERE parent = ? AND profile = ? AND phase = 'pending'"
  ).get(parent, profile)) return 'Another dispatch of this profile is unresolved. Check the writer registry.';
  const denied = atCapacity(db, repo, cap);
  if (denied) return denied;
  db.prepare(`
    INSERT INTO writers (parent, profile, repo, call, phase, updated_at, foreground_proof_eligible)
    VALUES (?, ?, ?, ?, 'pending', ?, ?)
  `).run(parent, profile, repo, call, now, foregroundProofEligible === true && profile !== 'aedile' ? 1 : 0);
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

const NO_SEND_INTENT = `NOT EXISTS (
  SELECT 1 FROM writer_send_intents AS intent
  WHERE intent.parent = writer.parent AND intent.writer_call = writer.call
)`;

/** Apply exact host completion proof for the original foreground launch, retaining its agent ID. */
export function completeNativeWriter(db, { parent, call, profile, agent, now }) {
  if (typeof agent !== 'string' || !agent || agent.trim() !== agent) return null;
  db.prepare(`
    UPDATE writers AS writer SET agent = $agent, phase = 'stopped',
      foreground_proof_eligible = 0, foreground_completion_used = 1, updated_at = $now
    WHERE writer.parent = $parent AND writer.call = $call AND writer.profile = $profile
      AND writer.profile <> 'aedile' AND writer.foreground_proof_eligible = 1
      AND ${NO_SEND_INTENT}
      AND (
        (writer.phase = 'active' AND writer.agent = $agent)
        OR (writer.phase = 'pending' AND writer.agent = '' AND NOT EXISTS (
          SELECT 1 FROM writers AS known
          WHERE known.parent = writer.parent AND known.agent = $agent AND known.call <> writer.call
        ))
      )
  `).run({ $parent: parent, $call: call, $profile: profile, $agent: agent, $now: now });
  return null;
}

/** Apply an accepted native stop when it can establish that the current work ended. */
export function stopWriter(db, { parent, agent, profile, now }) {
  // After completion proof replaces a stop, a later uncorrelated stop may belong to that launch.
  // Keep the marker through reuse and owner recovery because the old stop can still arrive.
  db.prepare(`
    UPDATE writers AS writer SET phase = 'stopped', foreground_proof_eligible = 0, updated_at = ?
    WHERE writer.parent = ? AND writer.agent = ? AND writer.profile = ?
      AND writer.phase = 'active' AND writer.foreground_completion_used = 0 AND ${NO_SEND_INTENT}
  `).run(now, parent, agent, profile);
}

/** Undo an exact denied call, or release a writer the owner verified has stopped. */
export function releaseReservation(db, { parent, call, now, verifiedStop = false }) {
  const intentCall = verifiedStop ? 'writer_call' : 'send_call';
  db.prepare(`DELETE FROM writer_send_intents WHERE parent = ? AND ${intentCall} = ?`).run(parent, call);
  db.prepare("DELETE FROM writers WHERE parent = ? AND call = ? AND phase = 'pending'")
    .run(parent, call);
  const eligible = verifiedStop ? "IN ('active', 'resuming')" : "= 'resuming'";
  db.prepare(`
    UPDATE writers AS writer SET phase = 'stopped', foreground_proof_eligible = 0, updated_at = ?
    WHERE writer.parent = ? AND writer.call = ? AND writer.phase ${eligible} AND ${NO_SEND_INTENT}
  `).run(now, parent, call);
}

function recordNativeSend(db, { parent, call, writerCall }) {
  // An alias may resolve to any live native writer in the parent session.
  // Record each candidate without charging an additional slot.
  db.prepare(`
    INSERT INTO writer_send_intents (parent, send_call, writer_call)
      SELECT parent, ?, call FROM writers
      WHERE parent = ? AND profile <> 'aedile' AND phase <> 'stopped'
        AND (? IS NULL OR call = ?)
    ON CONFLICT DO NOTHING
  `).run(call, parent, writerCall, writerCall);
}

/** Reuse an active writer's reservation or acquire capacity for a stopped writer before delivery. */
export function resumeWriter(db, { parent, agent, call, cap, now, remote }) {
  const writer = remote
    ? db.prepare("SELECT parent, call, repo, phase FROM writers WHERE agent = ? AND profile = 'aedile'").get(agent)
    : db.prepare("SELECT parent, call, repo, phase FROM writers WHERE parent = ? AND agent = ? AND profile <> 'aedile'")
      .get(parent, agent);
  if (!remote && (!writer || writer.phase === 'active')) {
    if (!writer && db.prepare(
      "SELECT 1 FROM writers WHERE parent = ? AND profile <> 'aedile' AND phase = 'stopped'"
    ).get(parent)) return 'Use the exact writer ID when sending to a stopped writer in this session.';
    recordNativeSend(db, { parent, call, writerCall: writer?.call ?? null });
    return null;
  }
  if (writer?.phase === 'resuming') {
    if (writer.parent === parent && writer.call === call) return null;
    return 'This writer already has an unresolved resume. Wait for it to start or verify that it stopped.';
  }
  if (!writer || writer.phase !== 'stopped') return null;
  const denied = atCapacity(db, writer.repo, cap);
  if (denied) return denied;
  db.prepare(`
    UPDATE writers SET phase = 'resuming', foreground_proof_eligible = 0, updated_at = ?, parent = ?, call = ?
    WHERE parent = ? AND call = ?
  `).run(now, parent, call, writer.parent, writer.call);
  return null;
}

export function confirmResume(db, { parent, agent, profile, call, now }) {
  db.prepare(`UPDATE writers SET phase = 'active', updated_at = ?
    WHERE parent = ? AND agent = ? AND profile = ? AND phase = 'resuming'
      AND (? = '' OR call = ?)`)
    .run(now, parent, agent, profile, call, call);
}

/** List live reservations in the owner recovery format. */
export function openReservations(db) {
  return db.prepare(`
    SELECT parent, profile, repo, call, agent, phase, updated_at
    FROM writers WHERE phase <> 'stopped' ORDER BY repo, parent, call
  `).all();
}
