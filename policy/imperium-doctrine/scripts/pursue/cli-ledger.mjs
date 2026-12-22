// `pursue question ...`, `pursue answer` and `pursue ledger ...`. Each returns { code, out } (exit code and text).
import fs from 'node:fs';
import { addQuestion, answerEntry, briefEntries, checkIn, ledgerPath, questionsPath, readLedger, readQuestions, today, writeQuestions } from './ledger.mjs';
import { writeTextAtomic } from './result.mjs';

const fail = (msg) => ({ code: 2, out: `error: ${msg}` });
const qLine = (q) => `${q.id} [${q.state}, surfaced ${q.surfacedCount}x] ${q.text}${q.blocks.length ? ` (blocks ${q.blocks.join(', ')})` : ''}`;
const list = (v) => (v ? v.split(',').map((s) => s.trim()).filter(Boolean) : []);

function questionAdd(args, env) {
  const { id, text, blocks } = args.values;
  if (!id || !text) return fail('question add needs --id and --text');
  const qs = readQuestions(env);
  if (!qs.ok) return fail(qs.error);
  const next = addQuestion(qs.value, { id, text, blocks: list(blocks) }, new Date().toISOString());
  if (!next.ok) return fail(next.error);
  const w = writeQuestions(env, next.value);
  return w.ok ? { code: 0, out: `queued ${id}` } : fail(w.error);
}

/** One check-in: prints each question to surface now, nothing for the others. */
function questionCheckin(args, env) {
  const qs = readQuestions(env);
  if (!qs.ok) return fail(qs.error);
  const r = checkIn(qs.value, list(args.values.blocked));
  if (r.unknown.length) return fail(`blocked event names unknown question(s): ${r.unknown.join(', ')}`);
  if (r.shown.length) {
    const w = writeQuestions(env, r.questions);
    if (!w.ok) return fail(w.error);
  }
  return { code: 0, out: r.shown.length ? r.shown.map((q) => `question ${qLine(q)}`).join('\n') : 'no questions to surface' };
}

function questionList(args, env) {
  const qs = readQuestions(env);
  if (!qs.ok) return fail(qs.error);
  return { code: 0, out: qs.value.length ? qs.value.map(qLine).join('\n') : 'no questions' };
}

/** Append the owner's answer to the ledger verbatim, with today's date, and mark the question answered. */
function answer(args, env) {
  const id = args.positionals[1];
  const text = args.values.text ?? args.positionals[2];
  if (!id || typeof text !== 'string' || text === '') return fail('answer needs a question id and the owner\'s text: pursue answer <id> "<verbatim text>" (or --text)');
  const qs = readQuestions(env);
  if (!qs.ok) return fail(qs.error);
  const q = qs.value.find((x) => x.id === id);
  if (!q) return fail(`no question ${id}`);
  if (q.state === 'answered') return fail(`question ${id} is already answered; a correction is a new ledger entry with supersedes`);
  const led = readLedger(env);
  if (!led.ok) return fail(led.error);
  const entry = answerEntry(q, text, today());
  const prior = fs.existsSync(ledgerPath(env)) ? fs.readFileSync(ledgerPath(env), 'utf8') : '';
  const wl = writeTextAtomic(ledgerPath(env), `${prior}${prior && !prior.endsWith('\n') ? '\n' : ''}${JSON.stringify(entry)}\n`);
  if (!wl.ok) return fail(wl.error);
  const wq = writeQuestions(env, qs.value.map((x) => (x.id === id ? { ...x, state: 'answered' } : x)));
  return wq.ok ? { code: 0, out: `recorded ${entry.id} (${entry.date}) in ${ledgerPath(env)}` } : fail(wq.error);
}

function ledgerList(args, env) {
  const led = readLedger(env);
  if (!led.ok) return fail(led.error);
  const entries = args.values.brief !== undefined ? briefEntries(led.value, args.values.brief) : led.value;
  return { code: 0, out: entries.length ? entries.map((e) => JSON.stringify(e)).join('\n') : 'no ledger entries' };
}

/** Dispatch `question <sub>`. */
export function questionCommand(args, env) {
  switch (args.positionals[1]) {
    case 'add': return questionAdd(args, env);
    case 'checkin': return questionCheckin(args, env);
    case 'list': return questionList(args, env);
    default: return fail(`question subcommands: add, checkin, list (queue file ${questionsPath(env)})`);
  }
}

export const answerCommand = answer;

/** Dispatch `ledger <sub>`. */
export function ledgerCommand(args, env) {
  return args.positionals[1] === 'list' ? ledgerList(args, env) : fail('ledger subcommands: list');
}
