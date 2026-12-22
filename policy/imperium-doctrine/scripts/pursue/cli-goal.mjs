// `pursue goal ...` subcommands: init, check, status, close. Each returns { code, out } (exit code and text).
import fs from 'node:fs';
import path from 'node:path';
import { checkRecord, closeVerdict, goalDir, goalFilePath, initGoal, loadGoal, runChecks } from './goal.mjs';
import { readText, parseJson, writeTextAtomic } from './result.mjs';

const fail = (msg) => ({ code: 2, out: `error: ${msg}` });

/** The goal file named by a positional id or --file. */
function goalFile(args, env) {
  if (args.values.file) return { ok: true, value: path.resolve(args.values.file) };
  const id = args.positionals[2];
  return id ? { ok: true, value: goalFilePath(env, id) } : { ok: false, error: 'name a goal id or --file <path>' };
}

const lastCheckPath = (env, id) => path.join(goalDir(env, id), 'last-check.json');

function readLast(env, id) {
  const t = readText(lastCheckPath(env, id));
  if (!t.ok) return null;
  const j = parseJson(t.value);
  return j.ok ? j.value : null;
}

function goalInit(args, env) {
  const { id, text } = args.values;
  if (!id || !text) return fail('goal init needs --id and --text');
  const file = args.values.file ? path.resolve(args.values.file) : goalFilePath(env, id);
  const r = initGoal(file, id, text, fs.existsSync);
  return r.ok ? { code: 0, out: `created ${file}; add its checks, then run: pursue goal check ${args.values.file ? `--file ${file}` : id}` } : fail(r.error);
}

async function goalCheck(args, env) {
  const f = goalFile(args, env);
  if (!f.ok) return fail(f.error);
  const loaded = loadGoal(f.value);
  if (!loaded.ok) return fail(loaded.error);
  const results = await runChecks(loaded.value.goal, { cwd: args.values.cwd });
  const rec = checkRecord(loaded.value, results, new Date().toISOString());
  const saved = writeTextAtomic(lastCheckPath(env, loaded.value.goal.id), JSON.stringify(rec, null, 2) + '\n');
  const lines = results.map((r) => `${r.pass ? 'true ' : 'false'} ${r.id}${r.reason ? `: ${r.reason}` : ''} (${r.ms} ms)`);
  const note = saved.ok ? [] : [`warning: check run not recorded: ${saved.error}`];
  return { code: rec.done ? 0 : 1, out: [...lines, ...note, rec.line].join('\n') };
}

function goalStatus(args, env) {
  const f = goalFile(args, env);
  if (!f.ok) return fail(f.error);
  const loaded = loadGoal(f.value);
  if (!loaded.ok) return fail(loaded.error);
  const last = readLast(env, loaded.value.goal.id);
  if (!last) return { code: 1, out: `${loaded.value.goal.id}: not run` };
  const changed = last.hash !== loaded.value.hash ? ' (goal file changed since)' : '';
  const lines = (last.results ?? []).map((r) => `${r.pass ? 'true ' : 'false'} ${r.id}${r.reason ? `: ${r.reason}` : ''} at ${r.at}`);
  return { code: last.done && !changed ? 0 : 1, out: [...lines, `${last.line} at ${last.at}${changed}`].join('\n') };
}

function goalClose(args, env) {
  const f = goalFile(args, env);
  if (!f.ok) return fail(f.error);
  const loaded = loadGoal(f.value);
  if (!loaded.ok) return fail(loaded.error);
  const id = loaded.value.goal.id;
  const v = closeVerdict(loaded.value, readLast(env, id));
  if (!v.ok) return { code: 1, out: `refused: ${v.error}` };
  const w = writeTextAtomic(path.join(goalDir(env, id), 'closed.json'), JSON.stringify({ at: new Date().toISOString(), hash: loaded.value.hash }) + '\n');
  return w.ok ? { code: 0, out: `closed ${id}` } : fail(w.error);
}

/** Dispatch `goal <sub>`. */
export async function goalCommand(args, env) {
  switch (args.positionals[1]) {
    case 'init': return goalInit(args, env);
    case 'check': return goalCheck(args, env);
    case 'status': return goalStatus(args, env);
    case 'close': return goalClose(args, env);
    default: return fail('goal subcommands: init, check, status, close');
  }
}
