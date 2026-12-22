// `pursue question ...`, `pursue answer` and `pursue ledger ...`. Each returns { code, out } (exit code and text).
import { isDeepStrictEqual } from 'node:util';
import {
  addQuestion, answerEntry, appendLedger, briefEntries, checkIn, ledgerPath, questionsPath, readLedger,
  readLedgerSnapshot, readQuestions, today, withLedgerLock, writeQuestions,
} from './ledger.mjs';
import { runSeed } from './ledger-seed.mjs';
import { andThen, err, ok } from './result.mjs';

const fail = (msg) => ({ code: 2, out: `error: ${msg}` });
const qLine = (q) => `${q.id} [${q.state}, surfaced ${q.surfacedCount}x] ${q.text}${q.blocks.length ? ` (blocks ${q.blocks.join(', ')})` : ''}`;
const list = (v) => (v ? v.split(',').map((s) => s.trim()).filter(Boolean) : []);

function questionAdd(args, env) {
  const { id, text, blocks } = args.values;
  if (!id || !text) return fail('question add needs --id and --text');
  return mutation(env, () => addToQueue(env, { id, text, blocks: list(blocks) }));
}

function mutation(env, run) {
  const result = withLedgerLock(env, run);
  return result.ok ? { code: 0, out: result.value } : fail(result.error);
}

function addToQueue(env, question) {
  const qs = readQuestions(env);
  if (!qs.ok) return qs;
  const next = addQuestion(qs.value, question, new Date().toISOString());
  return andThen(next, (questions) => andThen(writeQuestions(env, questions), () => ok(`queued ${question.id}`)));
}

/** One check-in: prints each question to surface now, nothing for the others. */
function questionCheckin(args, env) {
  return mutation(env, () => surfaceQuestions(env, list(args.values.blocked)));
}

function surfaceQuestions(env, blocked) {
  const qs = readQuestions(env);
  if (!qs.ok) return qs;
  const r = checkIn(qs.value, blocked);
  if (r.unknown.length) return err(`blocked event names unknown question(s): ${r.unknown.join(', ')}`);
  if (!r.shown.length) return ok('no questions to surface');
  return andThen(writeQuestions(env, r.questions), () => ok(r.shown.map((q) => `question ${qLine(q)}`).join('\n')));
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
  return mutation(env, () => recordAnswer(env, id, text));
}

function recordAnswer(env, id, text) {
  const qs = readQuestions(env);
  if (!qs.ok) return qs;
  const q = qs.value.find((x) => x.id === id);
  if (!q) return err(`no question ${id}`);
  if (q.state === 'answered') return err(`question ${id} is already answered; a correction is a new ledger entry with supersedes`);
  const led = readLedgerSnapshot(env);
  if (!led.ok) return led;
  const saved = saveAnswer(env, led.value, q, text);
  if (!saved.ok) return saved;
  const answered = qs.value.map((question) => question.id === id ? { ...question, state: 'answered' } : question);
  return andThen(writeQuestions(env, answered), () =>
    ok(`recorded ${saved.value.id} (${saved.value.date}) in ${ledgerPath(env)}`));
}

function saveAnswer(env, snapshot, q, text) {
  const entry = answerEntry(q, text, today());
  const prior = snapshot.entries.find((item) => item.id === entry.id);
  if (prior === undefined) return andThen(appendLedger(env, snapshot, [entry]), () => ok(entry));
  // If the ledger append succeeded but the queue update failed, finish the same answer using the original date.
  if (typeof prior.date === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(prior.date) &&
      isDeepStrictEqual(prior, answerEntry(q, text, prior.date))) return ok(prior);
  return err('existing ledger entry conflicts with this answer');
}

function ledgerList(args, env) {
  const led = readLedger(env);
  if (!led.ok) return fail(led.error);
  const entries = args.values.brief !== undefined ? briefEntries(led.value, args.values.brief) : led.value;
  return { code: 0, out: entries.length ? entries.map((e) => JSON.stringify(e)).join('\n') : 'no ledger entries' };
}

function ledgerSeed(args, env) {
  const options = args.tokens.filter(({ kind }) => kind === 'option');
  if (args.positionals.length !== 2 || options.length !== 1 || options[0].name !== 'file') {
    return fail('usage: pursue ledger seed --file <absolute local path>');
  }
  return runSeed(args.values.file, env);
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
  switch (args.positionals[1]) {
    case 'list': return ledgerList(args, env);
    case 'seed': return ledgerSeed(args, env);
    default: return fail('ledger subcommands: list, seed');
  }
}
