#!/usr/bin/env node
// PreToolUse (mcp__imperium__respond_permission|mcp__imperium__answer_questions): a subagent never decides on its own.
// - answer_questions from a subagent: denied (the user's or root's call).
// - respond_permission "deny" passes; "allow_for_session" is denied (it widens the grant beyond one request).
// - respond_permission "allow" passes only when `fetchPending` returns the daemon's own record of that request, the
//   request id matches, and the deterministic classifier (scripts/shepherd/classify.mjs, owner scope OD6: plain file
//   operations whose every path resolves inside the session's environment folders) returns confined. Everything
//   else, and any error, is denied. Root (no agent_id) is never affected.
// `fetchPending(sessionId, requestId)` must return { request: { request_id, session_id, tool, args }, folders } from the
// daemon (an Imperium MCP read), never from model-supplied text. No such source exists yet, so the default returns null
// and every subagent allow is denied until Imperium exposes structured request arguments.
// Fails closed: the hook's own modules are loaded inside the error handling (a failed load denies instead of exiting
// with an error the host would ignore), and `fetchPending` is raced against a timeout that denies.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const RESPOND = 'mcp__imperium__respond_permission';
const ANSWER = 'mcp__imperium__answer_questions';
/** How long `fetchPending` may take before the request is denied (below the host's hook timeout). */
const FETCH_TIMEOUT_MS = 5000;

// Built without any module of this repository, so a deny can be produced when none of them loads.
const deny = (why) => ({
  hookSpecificOutput: { hookEventName: 'PreToolUse', permissionDecision: 'deny', permissionDecisionReason: `DOCTRINE-DENY:root-answers: ${why}` },
});
const isSubagent = (input) => typeof input?.agent_id === 'string' && input.agent_id.trim() !== '';

/** The daemon's record of a pending request, or null. Replace when Imperium exposes structured request arguments. */
export async function noPendingSource() {
  return null;
}

/** The hook's modules, or { error } when one fails to load (never throws). */
export async function loadModules() {
  try {
    const [shepherd, io] = await Promise.all([import('../shepherd/classify.mjs'), import('./lib/hook-io.mjs')]);
    return { shepherd, io };
  } catch (error) {
    return { error };
  }
}

/** `promise`, or a rejection after `ms` milliseconds. */
function withTimeout(promise, ms) {
  let timer;
  const timeout = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error(`no answer within ${ms} ms`)), ms);
  });
  return Promise.race([promise, timeout]).finally(() => clearTimeout(timer));
}

/**
 * @param {object} input PreToolUse input
 * @param {{ fetchPending?: Function, protect?: string[], load?: Function, timeoutMs?: number }} deps
 * @returns {Promise<object|null>} a deny decision, or null to let the call proceed
 */
export async function handle(input, { fetchPending = noPendingSource, protect = [], load = loadModules, timeoutMs = FETCH_TIMEOUT_MS } = {}) {
  try {
    if (input.hook_event_name && input.hook_event_name !== 'PreToolUse') return null;
    const tool = typeof input.tool_name === 'string' ? input.tool_name : '';
    if (tool !== RESPOND && tool !== ANSWER) return null;
    if (!isSubagent(input)) return null;
    if (tool === ANSWER) return deny('subagents do not answer session questions; return them to root.');
    const ti = input.tool_input;
    if (!ti || typeof ti !== 'object') return deny('unparseable tool input.');
    if (ti.decision === 'deny') return null;
    if (ti.decision !== 'allow') return deny('subagents may only allow one request at a time, never for the session.');
    if (typeof ti.session_id !== 'string' || !ti.session_id || !Number.isInteger(ti.request_id)) return deny('unparseable session or request id.');
    const mods = await load();
    if (!mods || mods.error) return deny(`hook modules failed to load, failing closed: ${mods?.error?.message ?? 'unknown'}`);
    const { classify, validateFolders } = mods.shepherd;
    const got = await withTimeout(Promise.resolve().then(() => fetchPending(ti.session_id, ti.request_id)), timeoutMs);
    if (!got || !got.request) return deny('no daemon record of this request to verify.');
    if (got.request.request_id !== ti.request_id || got.request.session_id !== ti.session_id) return deny('request id or session does not match the daemon record.');
    const v = validateFolders(got.folders, { protect });
    if (!v.ok) return deny(`folder set refused: ${v.reason}`);
    const c = classify(got.request, v.folders, { ownSession: ti.session_id });
    return c.decision === 'confined' ? null : deny(`escalate to root: ${c.reason}`);
  } catch (e) {
    return deny(`hook error, failing closed: ${e?.message ?? e}`);
  }
}

/** Whether this file is the process entry point (hook-io's isMain, inlined so it works when no module loads). */
function isEntry() {
  try {
    return !!process.argv[1] && fs.realpathSync(path.resolve(process.argv[1])) === fs.realpathSync(fileURLToPath(import.meta.url));
  } catch {
    return false;
  }
}

if (isEntry()) {
  process.exitCode = 0;
  let out;
  try {
    const mods = await loadModules();
    if (mods.error) {
      out = deny(`hook modules failed to load, failing closed: ${mods.error?.message ?? mods.error}`);
    } else {
      const { parseInput, readStdin, trace } = mods.io;
      const input = parseInput(await readStdin());
      out = input ? await handle(input, { load: async () => mods }) : deny('unreadable hook input, failing closed.');
      try { trace('answer-guard', input, { out: out ? 'deny' : 'none' }); } catch { /* tracing never affects behavior */ }
    }
  } catch (e) {
    out = deny(`hook error, failing closed: ${e?.message ?? e}`);
  }
  if (out) process.stdout.write(`${JSON.stringify(out)}\n`);
}
