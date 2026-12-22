#!/usr/bin/env node
// PreToolUse (Agent|Task): workflow subagents never spawn further agents. Root (no agent_id) is never denied.
import { isMain, isSubagent, preToolDecision, runHook, str } from './lib/hook-io.mjs';

/** PreToolUse input for Agent or Task from a subagent: returns a deny decision object; null for root and every other tool. */
export function handle(input) {
  if (input.hook_event_name && input.hook_event_name !== 'PreToolUse') return null;
  const tool = str(input.tool_name);
  if (tool !== 'Agent' && tool !== 'Task') return null;
  if (!isSubagent(input)) return null;
  return preToolDecision(
    'deny',
    'DOCTRINE-DENY:leaf-spawn: Subagents do not spawn other agents. Do the work yourself, or return a blocker to root, which owns dispatch.',
  );
}

if (isMain(import.meta.url)) await runHook('leaf-guard', handle);
