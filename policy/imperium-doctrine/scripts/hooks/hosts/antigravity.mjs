import { parse as common } from '../lib/events.mjs';

/** Translate Antigravity's native tool envelope, including the case-sensitive CommandLine field. */
export function parse(input) {
  return common({
    hook_event_name: input.hookEventName, tool_name: input.toolCall?.name,
    tool_input: { command: input.toolCall?.args?.CommandLine },
    cwd: input.cwd, agent_id: input.agentId,
  });
}

/** Antigravity requires a JSON decision with exit zero even for denial. */
export function render({ decision, reason }) {
  return { decision, reason };
}
