#!/usr/bin/env node
// PostToolUse(SubagentHandback): append the result block's lessons to ${CLAUDE_PLUGIN_DATA}/lesson-candidates.jsonl,
// deduplicated by agent_id + task_id. A pointer hand-back is read through the result file it names (checked as the
// result gate checks it); a pointer whose file is missing or invalid yields nothing, since the gate refuses it. Silent;
// fails open.
import { isMain, isSubagent, runHook, str } from './lib/hook-io.mjs';
import { captureLessons, extractResult, loadSchema, schemaId } from './lib/result-block.mjs';
import { checkPointer, isMarkedInvalid, looksLikePointer } from './lib/report-inbox.mjs';

/** The result value behind a hand-back message (inline block or pointer file), or null. */
function resultOf(input, message, env) {
  if (looksLikePointer(message)) {
    if (isMarkedInvalid(message)) return null;
    const c = checkPointer(input, message, env);
    return c.ok ? c.value.result : null;
  }
  const r = extractResult(message, schemaId(loadSchema(env)));
  return r.found ? r.value : null;
}

/** PostToolUse input for a subagent SubagentHandback: appends the result's lessons to the candidates file. Always returns null. */
export function handle(input, env = process.env) {
  if (input.hook_event_name && input.hook_event_name !== 'PostToolUse') return null;
  if (str(input.tool_name) !== 'SubagentHandback' || !isSubagent(input)) return null;
  const message = input.tool_input?.message;
  if (typeof message !== 'string') return null;
  const result = resultOf(input, message, env);
  if (result) captureLessons(input, result, env);
  return null;
}

if (isMain(import.meta.url)) await runHook('lesson-capture', handle);
