// Decision ledger and question queue (doctrine-ledger/1). The ledger is append-only (ledger.jsonl); owner answers are
// stored verbatim. The question queue (questions.json) keeps each question to one surfacing, and a second only when a
// blocked event names it. Storage functions return Results; the state transitions are pure.
import fs from 'node:fs';
import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { readBytes, readFile } from './check-in/files.mjs';
import { andThen, err, isObject, isText, ok, parseJson, pursueDir, tryCatch } from './result.mjs';

export const LEDGER_SCHEMA = 'doctrine-ledger/1';
export const MAX_HISTORICAL_SEED_BYTES = 128 * 1024;
const ID_RE = /^[A-Za-z0-9][A-Za-z0-9._-]{0,79}$/;
const STATES = new Set(['queued', 'surfaced', 'blocking', 'answered']);
const LOCK_WAIT_MS = 5000;
const STATE_WRITE_CODES = new Set(['EACCES', 'EPERM', 'ERR_ACCESS_DENIED', 'EEXIST', 'ENOENT', 'ENOSPC', 'EIO', 'EINVAL']);
// A synchronous open keeps the durability requirement on the authorized path. Node's permission model
// can deny a separate fsync on the descriptor even when that path is writable.
// Node v24 conditionally exposes O_SYNC in src/node_constants.cc. Its bundled libuv defines
// UV_FS_O_SYNC on Windows and maps it to FILE_FLAG_WRITE_THROUGH.
// https://github.com/nodejs/node/blob/v24.x/deps/uv/include/uv/win.h#L642
// https://github.com/nodejs/node/blob/v24.x/deps/uv/src/win/fs.c#L554-L559
const WINDOWS_UV_O_SYNC = 0x08000000;
const SYNC_OPEN = fs.constants.O_SYNC || (process.platform === 'win32' ? WINDOWS_UV_O_SYNC : 0);
const STATE_OPEN = fs.constants.O_WRONLY | fs.constants.O_CREAT | fs.constants.O_EXCL | SYNC_OPEN;

export const ledgerPath = (env = process.env) => path.join(pursueDir(env), 'ledger.jsonl');
export const questionsPath = (env = process.env) => path.join(pursueDir(env), 'questions.json');

function acquireLock(lock) {
  const deadline = performance.now() + LOCK_WAIT_MS;
  const pause = new Int32Array(new SharedArrayBuffer(4));
  for (;;) {
    try {
      fs.mkdirSync(lock);
      return ok();
    } catch (error) {
      if (error.code !== 'EEXIST') return err('cannot acquire ledger lock');
    }
    if (performance.now() >= deadline) return err('ledger lock busy; retry after the current writer stops');
    Atomics.wait(pause, 0, 0, 25);
  }
}

/** Serialize all ledger and queue mutations within a Pursue data directory. */
export function withLedgerLock(env, fn) {
  const dir = pursueDir(env);
  const made = tryCatch(() => fs.mkdirSync(dir, { recursive: true, mode: 0o700 }));
  if (!made.ok) return err('cannot prepare ledger directory');
  const lock = path.join(dir, '.ledger.lock');
  const acquired = acquireLock(lock);
  if (!acquired.ok) return acquired;
  const result = tryCatch(fn);
  const released = tryCatch(() => fs.rmdirSync(lock));
  if (!released.ok) return err('cannot release ledger lock');
  return result.ok ? result.value : err('ledger operation failed');
}

/** Replace a state file from private, fully written bytes in the same directory. Call under the ledger lock. */
function replaceState(file, bytes) {
  const temporary = `${file}.${randomUUID()}.tmp`;
  let created = false;
  let stage = 'open';
  try {
    const fd = fs.openSync(temporary, STATE_OPEN, 0o600);
    created = true;
    try {
      stage = 'write';
      fs.writeFileSync(fd, bytes);
      if (SYNC_OPEN === 0) {
        stage = 'sync';
        fs.fsyncSync(fd);
      }
      stage = 'close';
    } finally {
      fs.closeSync(fd);
    }
    stage = 'rename';
    fs.renameSync(temporary, file);
    return ok();
  } catch (error) {
    if (created) tryCatch(() => fs.unlinkSync(temporary));
    const code = STATE_WRITE_CODES.has(error?.code) ? `: ${error.code}` : '';
    return err(`cannot replace ledger state file (${stage}${code})`);
  }
}

/** Today as YYYY-MM-DD (UTC), the date recorded on an answer. */
export const today = (now = new Date()) => now.toISOString().slice(0, 10);

function validateQuestion(q) {
  if (!isObject(q) || typeof q.id !== 'string' || !ID_RE.test(q.id)) return err(`question id must match ${ID_RE}`);
  if (!isText(q.text)) return err(`question ${q.id}: text must be non-empty`);
  if (!STATES.has(q.state)) return err(`question ${q.id}: bad state`);
  if (!Array.isArray(q.blocks) || !q.blocks.every((b) => typeof b === 'string')) return err(`question ${q.id}: blocks must be strings`);
  if (!Number.isInteger(q.surfacedCount) || q.surfacedCount < 0) return err(`question ${q.id}: bad surfacedCount`);
  return ok(q);
}

/** The queue ({ schema, questions }); a missing file is an empty queue, a malformed one an error. */
export function readQuestions(env) {
  const t = readFile(questionsPath(env), Infinity);
  if (!t.ok) return t.error === 'missing' ? ok([]) : err('cannot read question queue');
  return parseQuestions(t.value.text, LEDGER_SCHEMA);
}

/** Validate the question queue JSON. A caller can require the documented schema explicitly. */
export function parseQuestions(text, schema) {
  const j = parseJson(text);
  if (!j.ok) return err('questions.json: invalid JSON');
  if (schema !== undefined && j.value?.schema !== schema) return err('questions.json: invalid schema');
  if (!Array.isArray(j.value?.questions)) return err('questions.json: questions must be an array');
  const seen = new Set();
  for (const q of j.value.questions) {
    const v = validateQuestion(q);
    if (!v.ok) return v;
    if (seen.has(q.id)) return err(`questions.json: duplicate id ${q.id}`);
    seen.add(q.id);
  }
  return ok(j.value.questions);
}

/** Atomically replace the question queue. Call under the ledger lock. */
export const writeQuestions = (env, questions) =>
  replaceState(questionsPath(env), `${JSON.stringify({ schema: LEDGER_SCHEMA, questions }, null, 2)}\n`);

/** Queue a new question. */
export function addQuestion(questions, { id, text, blocks = [] }, askedAt) {
  const q = { id, askedAt, text, blocks, state: 'queued', surfacedCount: 0 };
  const v = validateQuestion(q);
  if (!v.ok) return v;
  if (questions.some((x) => x.id === id)) return err(`question ${id} already exists`);
  return ok([...questions, q]);
}

/**
 * One check-in: surface every queued question once, and surface a surfaced question a second time only when the
 * blocked event names it (state blocking). Returns { questions, shown } where shown are the questions to print now.
 */
export function checkIn(questions, blockedIds = []) {
  const blocked = new Set(blockedIds);
  const shown = [];
  const next = questions.map((q) => {
    const isBlocked = blocked.has(q.id);
    if (q.state === 'queued') {
      const u = { ...q, state: isBlocked ? 'blocking' : 'surfaced', surfacedCount: 1 };
      shown.push(u);
      return u;
    }
    if (q.state === 'surfaced' && isBlocked) {
      const u = { ...q, state: 'blocking', surfacedCount: q.surfacedCount + 1 };
      shown.push(u);
      return u;
    }
    return q;
  });
  return { questions: next, shown, unknown: [...blocked].filter((b) => !questions.some((q) => q.id === b)) };
}

/** Parse unique ledger entries. An optional byte budget applies to active rows and blank lines. */
export function parseLedger(text, activeByteLimit = Infinity) {
  const entries = [];
  const seen = new Set();
  let activeBytes = 0;
  for (const [i, line] of String(text).split(/(?<=\n)/).entries()) {
    if (!line.trim()) {
      activeBytes += Buffer.byteLength(line);
      continue;
    }
    const j = parseJson(line);
    if (!j.ok || !validLedgerRow(j.value)) return err(`ledger line ${i + 1}: not a ledger entry`);
    const entry = j.value;
    if (seen.has(entry.id)) return err(`ledger line ${i + 1}: duplicate entry ID`);
    if (entry.active !== false) activeBytes += Buffer.byteLength(line);
    seen.add(entry.id);
    entries.push(entry);
  }
  return activeBytes > activeByteLimit ? err('over limit') : ok(entries);
}

function validLedgerRow(entry) {
  return isObject(entry) && isText(entry.id) && (!Object.hasOwn(entry, 'active') || typeof entry.active === 'boolean');
}

function ledgerBytes(env) {
  const read = readBytes(ledgerPath(env), Infinity);
  if (read.ok) return ok(read.value.bytes);
  return read.error === 'missing' ? ok(Buffer.alloc(0)) : err('cannot read decision ledger');
}

/** Read and validate exactly the bytes retained by a later append. */
export function readLedgerSnapshot(env) {
  return andThen(ledgerBytes(env), (bytes) => {
    const decoded = tryCatch(() => new TextDecoder('utf-8', { fatal: true }).decode(bytes));
    if (!decoded.ok) return err('decision ledger is not UTF-8');
    return andThen(parseLedger(decoded.value), (entries) => ok({ bytes, entries }));
  });
}

/** Read the local audit ledger, treating a missing file as empty. */
export const readLedger = (env) => andThen(readLedgerSnapshot(env), ({ entries }) => ok(entries));

/** Append rows atomically without changing the existing prefix. Call under the ledger lock. */
export function appendLedger(env, snapshot, entries) {
  if (entries.length === 0) return ok();
  const { bytes } = snapshot;
  const separator = bytes.length > 0 && bytes.at(-1) !== 0x0a ? '\n' : '';
  const addition = Buffer.from(separator + entries.map((entry) => JSON.stringify(entry) + '\n').join(''));
  return replaceState(ledgerPath(env), Buffer.concat([bytes, addition]));
}

/** The ledger entry for an owner's answer: the text is stored exactly as given. */
export function answerEntry(question, text, date) {
  return {
    id: `A-${question.id}`, date, kind: 'owner', topic: question.id, rule: question.text, quote: text, quoteVerbatim: true,
    source: `question ${question.id}`, supersedes: null,
  };
}

/** Actionable entries for a brief, after active supersession and optional topic filtering. */
export function briefEntries(entries, topic) {
  const active = entries.filter((e) => e.active !== false);
  const superseded = new Set(active.map((e) => e.supersedes).filter(Boolean));
  return active.filter((e) => !superseded.has(e.id) && (!topic || e.topic === topic));
}
