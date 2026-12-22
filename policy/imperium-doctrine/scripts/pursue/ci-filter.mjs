// The CI classification step shared by the pursue-ci hook and output-trim: applies the signature register to a CI
// log that root fetched with Bash or PowerShell (`gh run view ... --log` or `--log-failed`, or `gh api .../logs`).
// Subagents' commands and every other command are left alone. Returns a Result: null when nothing matched or the
// input is out of scope, else the updated response with what was classified. Any error is a Result error; callers
// then leave the output unchanged, so the failure text reaches the model.
import { isSubagent } from '../hooks/lib/hook-io.mjs';
import { classifyText } from './classify.mjs';
import { ok } from './result.mjs';
import { readRegister } from './signatures.mjs';

const TOOLS = new Set(['Bash', 'PowerShell']);
const CI_LOG_RES = [/\bgh(?:\.exe)?\s+run\s+view\b[^\n]*\s--log(?:-failed)?\b/, /\bgh(?:\.exe)?\s+api\b[^\n]*\/logs\b/];

/** True when a command text fetches a CI job log. */
export const fetchesCiLog = (command) => typeof command === 'string' && CI_LOG_RES.some((re) => re.test(command));

/** True when the input is root's PostToolUse response to a CI log fetch, with text streams. */
export function inScope(input) {
  if (input?.hook_event_name && input.hook_event_name !== 'PostToolUse') return false;
  if (!TOOLS.has(input?.tool_name) || isSubagent(input)) return false;
  if (!fetchesCiLog(input.tool_input?.command)) return false;
  const r = input.tool_response;
  if (!r || typeof r !== 'object' || Array.isArray(r) || r.isImage === true) return false;
  return typeof r.stdout === 'string' || typeof r.stderr === 'string';
}

/** Classify a command response against the register (deps.readRegister and deps.now for tests). */
export function filterResponse(input, env = process.env, deps = {}) {
  if (!inScope(input)) return ok(null);
  const reg = (deps.readRegister ?? readRegister)(env);
  if (!reg.ok) return reg;
  if (reg.value.length === 0) return ok(null);
  const now = deps.now ?? Date.now();
  const resp = input.tool_response;
  const streams = ['stdout', 'stderr'].filter((k) => typeof resp[k] === 'string');
  const results = Object.fromEntries(streams.map((k) => [k, classifyText(resp[k], reg.value, now)]));
  const classified = streams.flatMap((k) => results[k].classified);
  const rechecks = streams.flatMap((k) => results[k].rechecks);
  if (classified.length === 0 && rechecks.length === 0) return ok(null);
  const updated = { ...resp, ...Object.fromEntries(streams.map((k) => [k, results[k].text])) };
  return ok({ resp: updated, classified, rechecks });
}
