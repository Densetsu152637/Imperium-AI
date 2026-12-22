// Failure-signature register (doctrine-signatures/1): entries that tie one exact CI failure to the PR that fixes it.
// This module owns the register: validation, storage, expiry and whether an entry may hide a failure now. Matching
// and classification of log text are in classify.mjs.
import path from 'node:path';
import { andThen, err, isObject, isText, ok, parseJson, pursueDir, readText, writeTextAtomic } from './result.mjs';

export const SIG_SCHEMA = 'doctrine-signatures/1';
export const MIN_PATTERN_CHARS = 8;
/** A live entry not re-checked against its owning PR for this long stops hiding failures. */
export const STALE_AFTER_HOURS = 24;
const ID_RE = /^[A-Za-z0-9][A-Za-z0-9._-]{0,79}$/;
const STATES = new Set(['live', 'expired']);

/** The register file: ${CLAUDE_PLUGIN_DATA}/pursue/signatures.jsonl. */
export const registerPath = (env = process.env) => path.join(pursueDir(env), 'signatures.jsonl');

function checkMatch(m, where) {
  if (!isObject(m)) return err(`${where}: match must be an object`);
  const byTest = 'test' in m || 'fileLine' in m;
  if (byTest && 'logPattern' in m) return err(`${where}: match is either test plus fileLine or logPattern, not both`);
  if (byTest) {
    if (!isText(m.test) || !isText(m.fileLine)) return err(`${where}: match.test and match.fileLine must both be non-empty strings`);
    if (!/:\d+$/.test(m.fileLine)) return err(`${where}: match.fileLine must end in :<line>`);
    return ok({ test: m.test.trim(), fileLine: m.fileLine.trim() });
  }
  if (!isText(m.logPattern)) return err(`${where}: match needs test plus fileLine, or logPattern`);
  if (m.logPattern.trim().length < MIN_PATTERN_CHARS) return err(`${where}: match.logPattern needs at least ${MIN_PATTERN_CHARS} characters`);
  return ok({ logPattern: m.logPattern.trim() });
}

function checkOptional(e, where) {
  if ('checked' in e && (typeof e.checked !== 'string' || Number.isNaN(Date.parse(e.checked)))) return err(`${where}: checked must be a date-time`);
  if ('unreadable' in e && typeof e.unreadable !== 'string') return err(`${where}: unreadable must be a string`);
  return ok(e);
}

/** One register entry validated; returns it normalised. */
export function validateEntry(e, where = 'entry') {
  if (!isObject(e)) return err(`${where} must be an object`);
  if (typeof e.id !== 'string' || !ID_RE.test(e.id)) return err(`${where}: id must match ${ID_RE}`);
  const at = `${where} (${e.id})`;
  if (!isText(e.repo)) return err(`${at}: repo must be a non-empty string`);
  if (!isObject(e.owner) || !Number.isInteger(e.owner.pr) || e.owner.pr < 1) return err(`${at}: owner.pr must be a positive integer`);
  if (!isText(e.owner.label)) return err(`${at}: owner.label must be a non-empty string`);
  if (!STATES.has(e.state)) return err(`${at}: state must be live or expired`);
  return andThen(checkOptional(e, at), () => andThen(checkMatch(e.match, at), (match) => ok({ ...e, match })));
}

/** Parse register text (one JSON object per line, blank lines ignored). Any bad line fails the whole register. */
export function parseRegister(text) {
  const entries = [];
  const ids = new Set();
  for (const [i, line] of String(text).split(/\r?\n/).entries()) {
    if (!line.trim()) continue;
    const r = andThen(parseJson(line), (v) => validateEntry(v, `line ${i + 1}`));
    if (!r.ok) return r;
    if (ids.has(r.value.id)) return err(`line ${i + 1}: duplicate id ${r.value.id}`);
    ids.add(r.value.id);
    entries.push(r.value);
  }
  return ok(entries);
}

/** Read the register; a missing file is an empty register. */
export function readRegister(env = process.env) {
  const t = readText(registerPath(env));
  if (!t.ok) return t.error === 'missing' ? ok([]) : err(`cannot read ${registerPath(env)}: ${t.error}`);
  const r = parseRegister(t.value);
  return r.ok ? r : err(`${registerPath(env)}: ${r.error}`);
}

/** Write the whole register atomically. */
export const writeRegister = (env, entries) =>
  writeTextAtomic(registerPath(env), entries.map((e) => JSON.stringify(e)).join('\n') + (entries.length ? '\n' : ''));

/** The register with one new entry appended; the id must be new. */
export function addEntry(entries, entry) {
  return andThen(validateEntry(entry), (e) =>
    entries.some((x) => x.id === e.id) ? err(`id ${e.id} already exists`) : ok([...entries, e]));
}

/**
 * Re-check every live entry against its owning PR. prState(repo, pr) resolves a Result of the PR state ("OPEN",
 * "MERGED" or "CLOSED"). A merged or closed PR expires the entry; an open one stamps `checked` with `nowIso`; a state
 * that cannot be read keeps the entry live but marks it `unreadable`, so it stops hiding failures until a later read
 * succeeds. Returns { entries, changed (newly expired), errors }.
 */
export async function expireEntries(entries, prState, nowIso) {
  const out = [];
  const changed = [];
  const errors = [];
  for (const e of entries) {
    if (e.state !== 'live') { out.push(e); continue; }
    const s = await prState(e.repo, e.owner.pr);
    const { unreadable: _old, ...rest } = e;
    if (!s.ok) {
      errors.push(`${e.id}: ${s.error}`);
      out.push({ ...rest, unreadable: s.error.slice(0, 200) });
      continue;
    }
    const state = String(s.value).toUpperCase();
    if (state === 'MERGED' || state === 'CLOSED') {
      const next = { ...rest, state: 'expired', checked: nowIso, expired: nowIso.slice(0, 10), expiredBy: state.toLowerCase() };
      changed.push(next);
      out.push(next);
    } else {
      out.push({ ...rest, checked: nowIso });
    }
  }
  return { entries: out, changed, errors };
}

/** When an entry was last checked (ms): `checked`, else the `added` date, else never (0). */
function checkedAt(e) {
  const t = Date.parse(e.checked ?? e.added ?? '');
  return Number.isNaN(t) ? 0 : t;
}

/**
 * Whether an entry may hide a matching failure at time `now` (ms): { hide: true }, or { hide: false, reason } for an
 * expired entry, one whose owning PR state could not be read, and one not re-checked within STALE_AFTER_HOURS.
 */
export function hidingState(e, now) {
  if (e.state === 'expired') return { hide: false, reason: `owning PR #${e.owner.pr} ${e.expiredBy ?? 'expired'}` };
  if (e.unreadable) return { hide: false, reason: `owning PR #${e.owner.pr} state unknown (${e.unreadable})` };
  if (now - checkedAt(e) > STALE_AFTER_HOURS * 3600 * 1000) {
    return { hide: false, reason: `not re-checked since ${e.checked ?? e.added ?? 'never'}; run pursue sig expire` };
  }
  return { hide: true };
}
