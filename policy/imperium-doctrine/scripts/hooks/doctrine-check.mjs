#!/usr/bin/env node
import { readFileSync } from 'node:fs';
import { dataDir } from './lib/data-dir.mjs';
import { intakeState } from './lib/intake-state.mjs';
import { FILE_PROSE_CAP_CHARS } from './lib/report-inbox.mjs';
import { validateResultText } from './lib/result-block.mjs';
import { shellGuard } from './lib/shell-guard.mjs';
import { doctrineName, skillRoles } from './skill-guard.mjs';

function check(args, env) {
  const [action, value, role] = args;
  if (action === 'skill-role' && args.length === 3 && role?.trim()) {
    const owner = skillRoles(env).get(doctrineName(value));
    if (!owner) return 'unknown-skill: Could not determine skill role.';
    return owner === 'root' && role !== 'root' ? 'root-only-skill: Only root may load this skill.' : null;
  }
  if (args.length !== 2) return 'usage: Expected a check and its argument.';
  if (action === 'git') {
    const result = shellGuard({ command: value, cwd: process.cwd(), shell: process.platform === 'win32' ? 'powershell' : 'bash',
      isLeaf: Boolean(env.DOCTRINE_ROLE && env.DOCTRINE_ROLE !== 'root') });
    return result.reason;
  }
  if (action === 'result') {
    const result = validateResultText(readFileSync(value, 'utf8'), env, { proseCap: FILE_PROSE_CAP_CHARS });
    if (!result.schemaLoaded) return 'result: Missing result schema.';
    return result.ok ? null : 'result: ' + result.errors.join(', ');
  }
  if (action === 'intake' && value === 'status') {
    const session = env.DOCTRINE_SESSION_ID || env.CLAUDE_SESSION_ID || env.CODEX_THREAD_ID;
    const state = intakeState(session, { ...env, CLAUDE_PLUGIN_DATA: dataDir(env) });
    return state === 'done' ? null : 'intake: ' + state;
  }
  return 'usage: Expected git, result, skill-role or intake status.';
}

function run(args, env) {
  try {
    return check(args, env);
  } catch {
    return 'check-error: Unable to complete check.';
  }
}

const reason = run(process.argv.slice(2), process.env);
if (reason) {
  console.error(reason.startsWith('DOCTRINE-DENY:') ? reason : 'DOCTRINE-DENY:' + reason);
  process.exitCode = 2;
}
