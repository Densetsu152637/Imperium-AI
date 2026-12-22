// Decision ledger and question queue (doctrine-ledger/1). The ledger is append-only (ledger.jsonl); owner answers are
// stored verbatim. The question queue (questions.json) keeps each question to one surfacing, and a second only when a
// blocked event names it. Storage functions return Results; the state transitions are pure.
import path from 'node:path';
import { err, isObject, isText, ok, parseJson, pursueDir, readText, writeTextAtomic } from './result.mjs';

export const LEDGER_SCHEMA = 'doctrine-ledger/1';
const ID_RE = /^[A-Za-z0-9][A-Za-z0-9._-]{0,79}$/;
const STATES = new Set(['queued', 'surfaced', 'blocking', 'answered']);

export const ledgerPath = (env = process.env) => path.join(pursueDir(env), 'ledger.jsonl');
export const questionsPath = (env = process.env) => path.join(pursueDir(env), 'questions.json');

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
  const t = readText(questionsPath(env));
  if (!t.ok) return t.error === 'missing' ? ok([]) : t;
  const j = parseJson(t.value);
  if (!j.ok) return j;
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

export const writeQuestions = (env, questions) =>
  writeTextAtomic(questionsPath(env), `${JSON.stringify({ schema: LEDGER_SCHEMA, questions }, null, 2)}\n`);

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

/** Ledger entries from the file's text (one JSON object per line); any bad line fails the read. */
export function parseLedger(text) {
  const entries = [];
  for (const [i, line] of String(text).split(/\r?\n/).entries()) {
    if (!line.trim()) continue;
    const j = parseJson(line);
    if (!j.ok || !isObject(j.value) || typeof j.value.id !== 'string') return err(`ledger line ${i + 1}: not a ledger entry`);
    entries.push(j.value);
  }
  return ok(entries);
}

export function readLedger(env) {
  const t = readText(ledgerPath(env));
  return t.ok ? parseLedger(t.value) : t.error === 'missing' ? ok([]) : t;
}

/** The ledger entry for an owner's answer: the text is stored exactly as given. */
export function answerEntry(question, text, date) {
  return {
    id: `A-${question.id}`, date, kind: 'owner', topic: question.id, rule: question.text, quote: text, quoteVerbatim: true,
    source: `question ${question.id}`, supersedes: null,
  };
}

/** Entries a brief must carry for a topic (all entries without a topic), skipping any a later entry supersedes. */
export function briefEntries(entries, topic) {
  const superseded = new Set(entries.map((e) => e.supersedes).filter(Boolean));
  return entries.filter((e) => !superseded.has(e.id) && (!topic || e.topic === topic));
}
