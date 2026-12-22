import { execFile } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { isRepository } from './records.mjs';
import { queuedRuns, QUEUE_QUERY_LIMIT } from './backlog-runs.mjs';
import { err, ok } from '../result.mjs';
import { localPath, MAX_ROWS, observed, readJson, timeOf } from './files.mjs';

const GH_TIMEOUT_MS = 5_000;
const GH_MAX_BYTES = 256 * 1024;
const FAILURE = new Set(['ACTION_REQUIRED', 'CANCELLED', 'ERROR', 'FAILURE', 'STALE', 'STARTUP_FAILURE', 'TIMED_OUT']);
const SUCCESS = new Set(['NEUTRAL', 'SKIPPED', 'SUCCESS']);
const PENDING = new Set(['EXPECTED', 'IN_PROGRESS', 'PENDING', 'QUEUED', 'REQUESTED', 'WAITING', '']);
const MERGEABLE = ['CONFLICTING', 'MERGEABLE', 'UNKNOWN'];
const HOME_ENV = new Set([
  'APPDATA', 'HOME', 'HOMEDRIVE', 'HOMEPATH', 'LOCALAPPDATA', 'SYSTEMROOT', 'USERPROFILE', 'WINDIR', 'XDG_CONFIG_HOME',
  'GH_TOKEN', 'GITHUB_TOKEN',
]);

function findGh(env, cwd) {
  const executable = process.platform === 'win32' ? 'gh.exe' : 'gh';
  const searchPath = Object.entries(env).find(([key]) => key.toUpperCase() === 'PATH')?.[1] ?? '';
  for (const part of searchPath.split(path.delimiter)) {
    const dir = localPath(part);
    if (!dir) continue;
    try {
      const file = fs.realpathSync(path.join(dir, executable));
      const relative = path.relative(cwd, file);
      if (relative === '' || (!relative.startsWith('..' + path.sep) && relative !== '..' && !path.isAbsolute(relative))) continue;
      if (fs.statSync(file).isFile()) {
        fs.accessSync(file, fs.constants.X_OK);
        return file;
      }
    } catch {
      // A PATH directory can lack gh or contain an unavailable executable.
    }
  }
  return null;
}

function ghEnv(env) {
  return {
    ...Object.fromEntries(Object.entries(env).filter(([key]) => HOME_ENV.has(key.toUpperCase()))),
    GH_HOST: 'github.com',
    GH_NO_UPDATE_NOTIFIER: '1',
    GH_NO_EXTENSION_UPDATE_NOTIFIER: '1',
    GH_PROMPT_DISABLED: '1',
  };
}

function execGh(executable, argv, options) {
  return new Promise((resolve) => {
    try {
      const child = execFile(executable, argv, options, (error, stdout) => {
        if (error?.code === 'ENOENT') resolve(err('tool unavailable'));
        else if (error?.code === 'ERR_CHILD_PROCESS_STDIO_MAXBUFFER') resolve(err('over limit'));
        else if (error?.killed) resolve(err('timed out'));
        else if (error) resolve(err('tool failed'));
        else resolve(ok(stdout));
      });
      child.stdin.end();
    } catch {
      resolve(err('tool unavailable'));
    }
  });
}

function checkState(check) {
  const state = check?.state ?? (check?.status === 'COMPLETED' ? check.conclusion : check?.status);
  if (FAILURE.has(state)) return 'red';
  if (SUCCESS.has(state)) return 'green';
  if (PENDING.has(state)) return 'pending';
  return 'unknown';
}

function pullOf(row) {
  if (!Number.isSafeInteger(row?.number) || row.number <= 0 || typeof row.isDraft !== 'boolean' ||
      !MERGEABLE.includes(row.mergeable) || !Array.isArray(row.statusCheckRollup) ||
      row.statusCheckRollup.length > MAX_ROWS) return null;
  const states = row.statusCheckRollup.map(checkState);
  const ci = ['red', 'unknown', 'pending', 'green'].find((state) => states.includes(state)) ?? 'no checks';
  return { number: row.number, draft: row.isDraft, mergeable: row.mergeable, ci };
}

function pulls(rows) {
  if (!Array.isArray(rows)) return err('invalid data');
  if (rows.length > MAX_ROWS) return err('over limit');
  const result = rows.map(pullOf);
  return result.includes(null) || new Set(result.map((row) => row?.number)).size !== result.length
    ? err('invalid data') : ok(result);
}

function runCount(rows, status) {
  if (!Array.isArray(rows)) return err('invalid data');
  if (rows.length > MAX_ROWS) return err('over limit');
  const ids = rows.map((row) => row?.databaseId);
  if (ids.some((id) => !Number.isSafeInteger(id) || id <= 0) ||
      new Set(ids).size !== ids.length || rows.some((row) => row.status !== status)) return err('invalid data');
  return ok(rows.length);
}

const READERS = [
  ['pulls', ['pr', 'list', '--state', 'open', '--json', 'number,isDraft,mergeable,statusCheckRollup'], 'pulls', pulls],
  ['queued', ['run', 'list', '--status', 'queued', '--json', 'databaseId,workflowDatabaseId,number,headSha,createdAt,status'], 'queued', queuedRuns],
  ['inProgress', ['run', 'list', '--status', 'in_progress', '--json', 'databaseId,status'], 'in_progress', (rows) => runCount(rows, 'in_progress')],
];

function dated(source, rows, at, repo, incomplete = false) {
  const [section, , , convert] = source;
  const result = convert(rows, at, incomplete);
  if (!result.ok) return result;
  return observed(section === 'queued' ? { repo, ...result.value } : { repo, rows: result.value }, at);
}

async function liveSection(source, { repo, executable, launch, options, clock }) {
  const [, argv] = source;
  const args = [...argv, '--limit', String(QUEUE_QUERY_LIMIT), '--repo', 'github.com/' + repo];
  const result = await Promise.resolve().then(() => launch(executable, args, options)).catch(() => err('tool failed'));
  if (!result.ok) return result;
  try {
    return dated(source, JSON.parse(result.value), clock(), repo);
  } catch {
    return err('invalid data');
  }
}

function fileSection(source, input, now) {
  if (!input.ok) return input;
  const [, , key] = source;
  const { at: modifiedAt, value } = input.value;
  const at = timeOf(value?.observed_at ?? modifiedAt);
  if (at === null || at > now || !isRepository(value?.repo)) return err('invalid data');
  if (key === 'queued' && Object.hasOwn(value, 'queued_complete') && typeof value.queued_complete !== 'boolean') {
    return err('invalid data');
  }
  return key in value ? dated(source, value[key], at, value.repo, key === 'queued' && value.queued_complete === false) : err('no input');
}

/** Read three independent GitHub sections from an explicit offline export or fixed foreground gh commands. */
export async function readGitHub({ repo, githubJson }, env, clock, launch = execGh) {
  const input = githubJson ? readJson(githubJson, GH_MAX_BYTES) : err('no input');
  const now = clock();
  if (!repo) return Object.fromEntries(READERS.map((source) => [source[0], fileSection(source, input, now)]));
  const executable = findGh(env, process.cwd());
  if (!executable) return Object.fromEntries(READERS.map(([key]) => [key, err('tool unavailable')]));
  const options = {
    cwd: os.homedir(), env: ghEnv(env), encoding: 'utf8', shell: false, windowsHide: true,
    timeout: GH_TIMEOUT_MS, maxBuffer: GH_MAX_BYTES, killSignal: 'SIGKILL',
  };
  const sections = await Promise.all(READERS.map(async (source) => {
    return [source[0], await liveSection(source, { repo, executable, launch, options, clock })];
  }));
  return Object.fromEntries(sections);
}
