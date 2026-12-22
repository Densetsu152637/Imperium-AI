#!/usr/bin/env node
import { isMain, preToolDecision, runHook } from './lib/hook-io.mjs';
import { handle as writerCap, writerProfile } from './writer-cap.mjs';
import { evaluatePolicy, policyCall } from '../pursue/policy.mjs';
import { toResult, tryCatch } from '../pursue/result.mjs';

const enabled = (env) => env.DOCTRINE_PURSUE_POLICY === '1';
const deny = (id, reason) => preToolDecision('deny', 'DOCTRINE-DENY:' + id + ': ' + reason);

/** The single PreToolUse entry for policy and the existing writer reservation. */
export async function handle(input, env = process.env, now = Date.now(), reserve = writerCap) {
  if (!enabled(env)) return reserve(input, env, now);
  const checked = tryCatch(() => {
    const call = policyCall(input, (profile) => writerProfile(profile) === 'implementer');
    if (!call.ok) return { id: 'D-OWN-012', reason: call.error };
    return call.value ? evaluatePolicy(call.value, env, now) : null;
  });
  if (!checked.ok) return deny('D-OWN-012', 'Policy hook failed. Check the Pursue state directory and retry.');
  const result = checked.value;
  if (result?.id) return deny(result.id, result.reason);

  const reserved = await toResult(Promise.resolve().then(() => reserve(input, env, now)));
  if (!reserved.ok) return deny('D-OWN-002', 'Check implementers_per_repo and the writer registry and retry.');
  const decision = reserved.value?.hookSpecificOutput;
  if (decision?.permissionDecision === 'deny') {
    const reason = 'implementers_per_repo and writer registry. ' + decision.permissionDecisionReason;
    return deny('D-OWN-002', result?.warning ? reason + ' ' + result.warning : reason);
  }
  return result?.warning
    ? { hookSpecificOutput: { hookEventName: 'PreToolUse', additionalContext: result.warning } }
    : null;
}

if (isMain(import.meta.url)) {
  if (enabled(process.env)) await runHook('pursue-policy', handle, process.env, 'claude', { requireInput: true });
  else await runHook('writer-cap', writerCap);
}
