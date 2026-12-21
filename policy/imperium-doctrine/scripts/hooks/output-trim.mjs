#!/usr/bin/env node
// PostToolUse(Bash|PowerShell): when a command's combined stdout and stderr exceed the `trimChars` option,
// save the full output under ${CLAUDE_PLUGIN_DATA}/tool-output/<session_id>/ and return updatedToolOutput with the
// head and tail of each stream plus one marker line. Same shape as the original; fails open (output unchanged).
// A response the pursue-ci hook classifies is left to that hook, which trims its result with trimResponse.
import fs from 'node:fs';
import path from 'node:path';
import { filterResponse } from '../pursue/ci-filter.mjs';
import { tryCatch } from '../pursue/result.mjs';
import { dataDir, isMain, runHook, safeSegment, str, trace } from './lib/hook-io.mjs';

export const DEFAULT_TRIM_CHARS = 12000;
export const KEEP_CHARS = 3000;
const MIN_KEEP_CHARS = 200;
export const RETENTION_MS = 7 * 24 * 60 * 60 * 1000;
const TOOLS = new Set(['Bash', 'PowerShell']);

/** The trimChars option: unset or invalid gives the default; 0 disables. */
export function trimThreshold(env = process.env) {
  const raw = str(env.CLAUDE_PLUGIN_OPTION_TRIMCHARS).trim();
  if (raw === '') return DEFAULT_TRIM_CHARS;
  const n = Number(raw);
  return Number.isFinite(n) && n >= 0 ? Math.floor(n) : DEFAULT_TRIM_CHARS;
}

/** Characters kept at each end: head plus tail stay within the threshold (100 left for the pointer lines). */
export function keepChars(threshold) {
  return Math.min(KEEP_CHARS, Math.max(MIN_KEEP_CHARS, Math.floor(threshold / 2) - 100));
}

function squeeze(text, keep) {
  if (text.length <= keep * 2) return { text, cut: 0 };
  const cut = text.length - keep * 2;
  return { text: `${text.slice(0, keep)}\n[... ${cut} chars omitted ...]\n${text.slice(-keep)}`, cut };
}

/** Best effort, per entry: a stray file or a locked one (EBUSY on Windows) skips only that entry, not later folders. */
function pruneOld(root, now) {
  const each = (list, fn) => { for (const x of list) tryCatch(() => fn(x)); };
  const listed = tryCatch(() => fs.readdirSync(root));
  if (!listed.ok) return;
  each(listed.value, (dir) => {
    const d = path.join(root, dir);
    each(fs.readdirSync(d), (f) => {
      const p = path.join(d, f);
      if (now - fs.statSync(p).mtimeMs > RETENTION_MS) fs.rmSync(p, { force: true });
    });
    if (fs.readdirSync(d).length === 0) fs.rmdirSync(d);
  });
}

/** True when the pursue-ci hook will replace this response (it then trims it itself); any error means false. */
function pursueClaims(input, env) {
  const r = tryCatch(() => filterResponse(input, env));
  return r.ok && r.value.ok && r.value.value !== null;
}

/** PostToolUse input for a Bash-like tool: returns an updated tool response with oversize stdout/stderr squeezed (full text saved to a file), or null when under the threshold, disabled, the shape is unexpected or the pursue-ci hook classifies it. */
export function handle(input, env = process.env) {
  if (input.hook_event_name && input.hook_event_name !== 'PostToolUse') return null;
  if (!TOOLS.has(str(input.tool_name))) return null;
  if (pursueClaims(input, env)) return null;
  const updated = trimResponse(input, input.tool_response, env);
  return updated ? { hookSpecificOutput: { hookEventName: 'PostToolUse', updatedToolOutput: updated } } : null;
}

/** A command response with oversize stdout/stderr squeezed (full text saved to a file), or null when nothing is cut. */
export function trimResponse(input, resp, env = process.env) {
  const threshold = trimThreshold(env);
  if (threshold === 0) return null;
  if (!resp || typeof resp !== 'object' || Array.isArray(resp)) {
    trace('output-trim', input, { skipped: 'unexpected tool_response', type: Array.isArray(resp) ? 'array' : typeof resp }, env);
    return null;
  }
  if (resp.isImage === true) return null;
  if (typeof resp.stdout !== 'string' && typeof resp.stderr !== 'string') {
    trace('output-trim', input, { skipped: 'unexpected tool_response', keys: Object.keys(resp) }, env);
    return null;
  }
  const stdout = typeof resp.stdout === 'string' ? resp.stdout : '';
  const stderr = typeof resp.stderr === 'string' ? resp.stderr : '';
  if (stdout.length + stderr.length <= threshold) return null;
  const keep = keepChars(threshold);
  const out = squeeze(stdout, keep);
  const err = squeeze(stderr, keep);
  const cut = out.cut + err.cut;
  if (cut === 0) return null;

  const now = Date.now();
  const root = path.join(dataDir(env), 'tool-output');
  const dir = path.join(root, safeSegment(input.session_id));
  fs.mkdirSync(dir, { recursive: true });
  const stamp = new Date(now).toISOString().replace(/[:.]/g, '-');
  const file = path.join(dir, `${stamp}-${safeSegment(input.tool_use_id)}.txt`);
  const body = stderr ? `${stdout}\n--- stderr ---\n${stderr}` : stdout;
  fs.writeFileSync(file, body, 'utf8');
  pruneOld(root, now);

  const marker = `[trimmed ${cut} chars; full output: ${file}; read it with tail/grep]`;
  return { ...resp, stdout: out.text ? `${out.text}\n${marker}` : marker, stderr: err.text };
}

if (isMain(import.meta.url)) await runHook('output-trim', handle);
