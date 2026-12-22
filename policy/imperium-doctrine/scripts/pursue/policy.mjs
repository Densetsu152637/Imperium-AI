import { ledgerPath } from './ledger.mjs';
import { isObject, ok, err, tryCatch } from './result.mjs';
import { isId } from './check-in/files.mjs';
import { readDecisionLedger } from './check-in/pool-read.mjs';
import { scopedPolicy } from './check-in/pool-policy.mjs';
import { isNodeId } from './check-in/pool-shape.mjs';
import { dispatchPath, heldResources, isModel, isUsagePct, readDispatch, readWeeklyUsage } from './policy-evidence.mjs';

const USAGE_KEY = 'usage.claudeImplementerMaxPct';
const ENVIRONMENT_KEY = 'local.environment';
const LOCKS_KEY = 'local.requireLocks';
const PIN_PREFIX = 'dispatch.model.';
const GUARD_KEY = 'guards.failClosed';
const USAGE_MAX_AGE = 6 * 60 * 60 * 1000;
const TYPES = {
  [USAGE_KEY]: isUsagePct,
  [ENVIRONMENT_KEY]: isId,
  [LOCKS_KEY]: (locks) => Array.isArray(locks) && locks.length <= 16 &&
    locks.every(isId) && new Set(locks).size === locks.length,
  [GUARD_KEY]: (value) => value === true,
};

const deny = (id, reason) => ({ id, reason });
const native = new Set(['Agent', 'Task']);
const start = 'mcp__imperium__start_session';
const send = 'mcp__imperium__send_message';
const nonempty = (value) => typeof value === 'string' && value.trim() !== '';

export function policyCall(input, isImplementer) {
  if (!isObject(input) || input.hook_event_name !== 'PreToolUse' || !isId(input.tool_name)) {
    return err('Malformed PreToolUse input. Check the Claude hook event and retry.');
  }
  const { tool_name: tool, tool_input: args, session_id: session, tool_use_id: id } = input;
  const imperium = tool === start || tool === send;
  if (!imperium && !native.has(tool)) return ok(null);
  if (!isId(session) || !isId(id) || !isObject(args)) {
    return err('Missing session, tool-use ID or tool inputs. Check the Claude event and retry.');
  }

  if (native.has(tool) && (!nonempty(args.prompt) ||
      (args.subagent_type !== undefined && !nonempty(args.subagent_type)) ||
      (args.model !== undefined && !isModel(args.model)))) {
    return err('Malformed Agent or Task inputs. Supply the prompt and valid profile and model fields.');
  }
  if (tool === start && (!isId(args.environment) || args.project_dir !== undefined ||
      (args.model !== undefined && !isModel(args.model)))) {
    return err('Imperium start requires an explicit environment ID and a valid model selector when supplied.');
  }
  if (tool === send && (!isId(args.session_id) || !nonempty(args.text))) {
    return err('Imperium message requires a session ID and message text.');
  }
  return ok({
    session, id, tool, imperium, start: tool === start, environment: args.environment,
    target: args.session_id, model: tool === send ? undefined : args.model,
    implementer: native.has(tool) && isImplementer(args.subagent_type),
  });
}

function acceptsKey(call, key) {
  return key === GUARD_KEY || key.startsWith(PIN_PREFIX) ||
    (call.implementer && key.startsWith('usage.')) || (call.imperium && key.startsWith('local.'));
}

function requiresDispatch(entries, call) {
  return call.imperium || entries.some((entry) => Object.keys(entry.policy ?? {}).some((key) =>
    acceptsKey(call, key) && (key.startsWith(PIN_PREFIX) || (entry.scope != null && entry.scope !== 'all'))));
}

function rulesFor(entries, call, dispatch) {
  const pin = PIN_PREFIX + dispatch?.task;
  const accepts = (key) => acceptsKey(call, key) &&
    (!key.startsWith(PIN_PREFIX) || key === pin || !isNodeId(key.slice(PIN_PREFIX.length)));
  return scopedPolicy(entries, dispatch, { accepts, types: { ...TYPES, [pin]: isModel } });
}

function usageVerdict(rules, usage, now) {
  const threshold = rules.get(USAGE_KEY);
  if (threshold === undefined) return deny('D-OWN-004', 'Record the applicable Claude implementer limit in the ledger.');
  if (!usage.ok) return deny('D-OWN-012', 'Repair policy/claude-usage.json or remove the invalid optional reading.');
  const reading = usage.value;
  if (!reading) return { warning: 'D-OWN-004: Weekly Claude usage is unavailable. Refresh the owner reading.' };
  if (now - reading.observedAt > USAGE_MAX_AGE) {
    return reading.percent >= 80
      ? deny('D-OWN-004', 'The weekly reading is over six hours old and at least 80%. Refresh it or use an Aedile implementer.')
      : { warning: 'D-OWN-004: Weekly Claude usage is over six hours old. Refresh the owner reading.' };
  }
  return reading.percent >= threshold
    ? deny('D-OWN-004', 'Weekly Claude usage reached the active limit. Use an Aedile implementer.')
    : null;
}

function localVerdict(rules, dispatch, resources) {
  const environment = rules.get(ENVIRONMENT_KEY);
  const locks = rules.get(LOCKS_KEY);
  if (environment === undefined || !locks) {
    return deny('D-OWN-005', 'Record the applicable Imperium environment and required locks in the ledger.');
  }
  if (dispatch.target.environment !== environment) {
    return deny('D-OWN-005', 'Use the Imperium environment specified by the applicable ledger rule.');
  }
  if (!resources.ok) return deny('D-OWN-005', 'Cannot verify held GPU and VRAM leases. Check the hardware lock root and active leases.');
  if (!['gpu', 'vram', ...locks].every((lock) => resources.value.has(lock))) {
    return deny('D-OWN-005', 'Acquire GPU, VRAM and any additional required leases for this Claude session.');
  }
  return null;
}

/** Read private evidence and evaluate the applicable active ledger claims. */
export function evaluatePolicy(call, env, now) {
  const ledgerFile = ledgerPath(env);
  const guarded = tryCatch(() => assessPolicy(call, env, now, ledgerFile));
  return guarded.ok ? guarded.value : deny('D-OWN-012', 'Policy evaluation failed. Check the private Pursue policy files and retry.');
}

function assessPolicy(call, env, now, ledgerFile) {
  const ledger = readDecisionLedger(env);
  if (!ledger.ok) {
    return deny('D-OWN-012', 'Ledger unavailable at ' + ledgerFile + '. Restore a valid active ledger and retry.');
  }
  const evidence = requiresDispatch(ledger.value, call) ? readDispatch(env, call, now) : ok(null);
  if (!evidence.ok) {
    const file = dispatchPath(env, call);
    return deny(call.imperium ? 'D-OWN-005' : 'D-OWN-012',
      'Exact invocation evidence is unavailable at ' + file + '. Have the owner or host record the current task, model and target.');
  }
  const dispatch = evidence.value;
  const rules = rulesFor(ledger.value, call, dispatch);
  if (!rules.ok) {
    return deny('D-OWN-012', 'Invalid or ambiguous applicable policy at ' + ledgerFile + '. Resolve the active ledger claims.');
  }
  const pin = rules.value.get(PIN_PREFIX + dispatch?.task);
  // A send has no model selector; every launch must state the pinned model itself, not rely on a host default.
  if (pin !== undefined && (pin !== dispatch.model || (call.tool !== send && call.model !== pin))) {
    return deny('model-pin', 'Pass the exact model pinned to this task in the active ledger as the model selector.');
  }
  if (call.imperium) return localVerdict(rules.value, dispatch, heldResources(env, call.session, now));
  if (call.implementer) return usageVerdict(rules.value, readWeeklyUsage(env, now), now);
  return null;
}
