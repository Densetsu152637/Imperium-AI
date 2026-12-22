// `pursue sig ...` subcommands: add, match, expire, list. Each returns { code, out } (exit code and text).
import { execFile } from 'node:child_process';
import fs from 'node:fs';
import { err, ok, parseJson, readText, toResult, tryCatch } from './result.mjs';
import { classifyText } from './classify.mjs';
import { addEntry, expireEntries, hidingState, readRegister, registerPath, writeRegister } from './signatures.mjs';

const fail = (msg) => ({ code: 2, out: `error: ${msg}` });
const nowIso = () => new Date().toISOString();

function sigAdd(args, env) {
  const v = args.values;
  const match = v['log-pattern'] ? { logPattern: v['log-pattern'] } : { test: v.test, fileLine: v['file-line'] };
  const entry = { id: v.id, repo: v.repo, match, owner: { pr: Number(v.pr), label: v.label ?? `waits on #${v.pr}` }, added: nowIso().slice(0, 10), checked: nowIso(), state: 'live' };
  const reg = readRegister(env);
  if (!reg.ok) return fail(reg.error);
  const next = addEntry(reg.value, entry);
  if (!next.ok) return fail(next.error);
  const w = writeRegister(env, next.value);
  return w.ok ? { code: 0, out: `added ${entry.id} to ${registerPath(env)}` } : fail(w.error);
}

function sigMatch(args, env) {
  const reg = readRegister(env);
  if (!reg.ok) return fail(reg.error);
  const text = args.values.file ? readText(args.values.file) : tryCatch(() => fs.readFileSync(0, 'utf8'));
  if (!text.ok) return fail(`cannot read ${args.values.file ?? 'stdin'}: ${text.error}`);
  const r = classifyText(text.value, reg.value);
  return { code: 0, out: r.text };
}

/** PR state through the user's existing gh authentication. */
function ghPrState(repo, pr) {
  return toResult(new Promise((resolve, reject) => {
    execFile('gh', ['pr', 'view', String(pr), '-R', repo, '--json', 'state', '--jq', '.state'], { timeout: 30000, windowsHide: true }, (e, stdout) => (e ? reject(e) : resolve(stdout.trim())));
  }));
}

/** PR states from a JSON file mapping "<repo>#<pr>" to a state (for replays and offline use). */
function fileStates(file) {
  const j = readText(file);
  const map = j.ok ? parseJson(j.value) : j;
  return (repo, pr) => {
    if (!map.ok) return Promise.resolve(err(`cannot read ${file}: ${map.error}`));
    const s = map.value[`${repo}#${pr}`];
    return Promise.resolve(typeof s === 'string' ? ok(s) : err(`no state for ${repo}#${pr} in ${file}`));
  };
}

async function sigExpire(args, env) {
  const reg = readRegister(env);
  if (!reg.ok) return fail(reg.error);
  const prState = args.values.states ? fileStates(args.values.states) : ghPrState;
  const r = await expireEntries(reg.value, prState, nowIso());
  const live = reg.value.filter((e) => e.state === 'live').length;
  if (live) {
    const w = writeRegister(env, r.entries);
    if (!w.ok) return fail(w.error);
  }
  const open = live - r.changed.length - r.errors.length;
  const out = [
    ...r.changed.map((e) => `expired ${e.id}: owning PR #${e.owner.pr} ${e.expiredBy}`),
    ...r.errors.map((e) => `unknown ${e} (it stops hiding failures until a read succeeds)`),
    ...(open > 0 ? [`re-checked ${open} live signature(s): owning PR open`] : []),
  ];
  return { code: r.errors.length ? 1 : 0, out: out.length ? out.join('\n') : 'no live signatures' };
}

function sigList(args, env) {
  const reg = readRegister(env);
  if (!reg.ok) return fail(reg.error);
  const now = Date.now();
  const line = (e) => {
    const h = hidingState(e, now);
    return `${e.id} ${e.state} ${h.hide ? 'hides' : `shown (${h.reason})`} ${e.repo} #${e.owner.pr} ${JSON.stringify(e.match)} "${e.owner.label}"`;
  };
  return { code: 0, out: reg.value.length ? reg.value.map(line).join('\n') : 'no signatures' };
}

/** Dispatch `sig <sub>`. */
export async function sigCommand(args, env) {
  switch (args.positionals[1]) {
    case 'add': return sigAdd(args, env);
    case 'match': return sigMatch(args, env);
    case 'expire': return sigExpire(args, env);
    case 'list': return sigList(args, env);
    default: return fail('sig subcommands: add, match, expire, list');
  }
}
