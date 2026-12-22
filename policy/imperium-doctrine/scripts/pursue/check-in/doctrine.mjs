import fs from 'node:fs';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { countVerdicts, FILE_MAX_BYTES, FILE_PROSE_CAP_CHARS, inboxDir } from '../../hooks/lib/report-inbox.mjs';
import { validateResultText } from '../../hooks/lib/result-block.mjs';
import { err, ok } from '../result.mjs';
import { entriesOf, fileError, isId, MAX_ROWS, observed, readFile, readJson, timeOf } from './files.mjs';

const INBOX_ROUND = /^(.+)\.r([1-9][0-9]*)\.md$/;

const GOAL_BLOCK = /^```json[ \t]*\r?\n([\s\S]*?)\r?\n```[ \t]*$/gm;

function goalChecks(text, goal) {
  const fenced = [...text.matchAll(GOAL_BLOCK)];
  if (fenced.length !== 1) return err('invalid data');
  try {
    const input = JSON.parse(fenced[0][1]);
    if (input?.schema !== 'doctrine-goal/1' || input.id !== goal || !Array.isArray(input.checks)) return err('invalid data');
    if (input.checks.length > MAX_ROWS) return err('over limit');
    const ids = input.checks.map((check) => check?.id);
    return ids.every(isId) && new Set(ids).size === ids.length ? ok(ids) : err('invalid data');
  } catch {
    return err('invalid data');
  }
}

/** Observe persisted check outcomes. Read check IDs and hash from the goal file. */
export function readGoal({ data, goal, goalFile }, now) {
  if (!goal) return err('no input');
  const dir = path.join(data, 'pursue', 'goals', goal);
  const source = readFile(goalFile ?? path.join(dir, 'goal.md'));
  if (!source.ok) return source;
  const currentChecks = goalChecks(source.value.text, goal);
  if (!currentChecks.ok) return currentChecks;
  const saved = readJson(path.join(dir, 'last-check.json'));
  if (!saved.ok) {
    const checks = currentChecks.value.map((id) => ({ id, pass: null, at: null }));
    return saved.error === 'missing' ? observed({ id: goal, verdict: 'not run', checks }, now) : saved;
  }
  const run = saved.value.value;
  const at = timeOf(run?.at);
  if (at === null || at > now || typeof run.done !== 'boolean' || !/^[a-f0-9]{64}$/.test(run.hash ?? '') ||
      !Array.isArray(run.results)) return err('invalid data');
  if (run.results.length > MAX_ROWS) return err('over limit');
  const checks = run.results.map((check) => ({ id: check?.id, pass: check?.pass, at: timeOf(check?.at) }));
  if (checks.some((c) => !isId(c.id) || typeof c.pass !== 'boolean' || c.at === null || c.at > at) ||
      new Set(checks.map((check) => check.id)).size !== checks.length) return err('invalid data');
  if (run.done !== (checks.length > 0 && checks.every((c) => c.pass))) return err('invalid data');
  const current = run.hash === createHash('sha256').update(source.value.text).digest('hex');
  if (current && (checks.length !== currentChecks.value.length ||
      checks.some((check, index) => check.id !== currentChecks.value[index]))) return err('invalid data');
  const verdict = !current ? 'goal changed' : run.done ? 'done' : 'not done';
  return observed({ id: goal, verdict, checks }, at);
}

function latestRounds(entries) {
  const latest = new Map();
  for (const entry of entries) {
    const match = INBOX_ROUND.exec(entry.name);
    if (!match || !isId(match[1])) continue;
    const [, task, roundText] = match;
    const round = Number(roundText);
    if (!Number.isSafeInteger(round)) continue;
    if (round > (latest.get(task)?.round ?? 0)) latest.set(task, { task, round, name: entry.name });
  }
  return [...latest.values()];
}

function leafRow(dir, round) {
  const file = readFile(path.join(dir, round.name), FILE_MAX_BYTES);
  if (!file.ok) return { id: round.task, status: file.error === 'unreadable' ? 'unknown' : 'invalid', open: null };
  // An empty environment resolves the installed schema and ignores caller-supplied schema overrides.
  const report = validateResultText(file.value.text, {}, { proseCap: FILE_PROSE_CAP_CHARS });
  if (!report.ok || !report.schemaLoaded) return { id: round.task, status: 'invalid', open: null };
  const counts = countVerdicts(report.value);
  return { id: round.task, status: report.value.status, open: counts.failed + counts.nulls };
}

/** Read the latest inbox rounds without advancing the inbox's last-look mark. */
export function readLeaves({ data, session }, now) {
  const dir = inboxDir(session, { DOCTRINE_DATA_DIR: data });
  const entries = entriesOf(dir);
  if (!entries.ok) return entries;
  const latest = latestRounds(entries.value);
  if (latest.length > MAX_ROWS) return err('over limit');
  return observed(latest.map((round) => leafRow(dir, round)), now);
}

const CLAUDE_LIVE_MAX_AGE_MS = 120_000;
const CLAUDE_LIVE_MAX_BYTES = 8192;

/** Read a recent, caller-provided live agent list for this exact Claude session. */
export function readClaudeLive({ claudeLiveJson, session }, now) {
  if (!claudeLiveJson) return err('no input');
  const input = readJson(claudeLiveJson, CLAUDE_LIVE_MAX_BYTES);
  if (!input.ok) return input;
  const { value } = input.value;
  const at = timeOf(value?.observed_at);
  if (value?.session_id !== session || at === null || at > now || !Array.isArray(value.live_agent_ids)) return err('invalid data');
  if (value.live_agent_ids.length > MAX_ROWS) return err('over limit');
  const ids = value.live_agent_ids;
  if (!ids.every(isId) || new Set(ids).size !== ids.length) return err('invalid data');
  return now - at > CLAUDE_LIVE_MAX_AGE_MS ? err('stale input') : observed(ids, at);
}

function transcriptActivity(dir, id, now) {
  try {
    const stat = fs.lstatSync(path.join(dir, 'agent-' + id + '.jsonl'));
    const at = Math.trunc(stat.mtimeMs);
    if (!stat.isFile() || at < 0 || at > now || !Number.isSafeInteger(at)) return err('invalid data');
    return ok({ id, at });
  } catch (error) {
    return fileError(error);
  }
}

function readListedTranscripts(dir, ids, now) {
  try {
    if (!fs.lstatSync(dir).isDirectory()) return err('unreadable');
  } catch (error) {
    return fileError(error);
  }
  return observed(ids.map((id) => {
    const found = transcriptActivity(dir, id, now);
    return found.ok ? found.value : { id, at: null };
  }), now);
}

/** Observe transcripts for known live IDs, or bounded transcript candidates when the live list is unknown. */
export function readClaude({ claudeProject, claudeLiveIds, session }, now) {
  if (!claudeProject) return err('no input');
  const dir = path.join(claudeProject, session, 'subagents');
  if (claudeLiveIds) return readListedTranscripts(dir, claudeLiveIds, now);
  const entries = entriesOf(dir);
  if (!entries.ok) return entries;
  const transcripts = entries.value.filter((item) => /^agent-[A-Za-z0-9][A-Za-z0-9._-]{0,119}\.jsonl$/.test(item.name));
  if (transcripts.length > MAX_ROWS) return err('over limit');
  const workers = [];
  for (const transcript of transcripts) {
    const worker = transcriptActivity(dir, transcript.name.slice(6, -6), now);
    if (!worker.ok) return worker;
    workers.push(worker.value);
  }
  return observed(workers, now);
}
