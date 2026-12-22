const EVENTS = new Map([
  ['SessionStart', 'session_start'], ['UserPromptSubmit', 'user_prompt'], ['PreToolUse', 'pre_tool'],
  ['PostToolUse', 'post_tool'], ['SubagentStart', 'subagent_start'], ['SubagentStop', 'subagent_stop'],
  ['PreCompact', 'pre_compact'], ['Stop', 'stop'],
]);
const TOOLS = new Map([
  ['Bash', 'shell'], ['PowerShell', 'shell'], ['exec_command', 'shell'], ['run_command', 'shell'],
  ['Edit', 'edit'], ['Write', 'edit'], ['apply_patch', 'edit'], ['edit_file', 'edit'], ['write_file', 'edit'],
  ['Read', 'read'], ['read_file', 'read'], ['Grep', 'search'], ['Glob', 'search'], ['grep_search', 'search'],
  ['Skill', 'skill'], ['Agent', 'spawn'], ['Task', 'spawn'], ['invoke_subagent', 'spawn'], ['spawn_agent', 'spawn'],
]);

/** Normalize the common event envelope. An event unknown to Doctrine has no policy attached. */
export function parse(input) {
  const name = input.tool_name;
  return {
    event: EVENTS.get(input.hook_event_name),
    tool: TOOLS.get(name) ?? (/^mcp__/.test(name) ? 'mcp' : undefined),
    command: input.tool_input?.command ?? input.tool_input?.cmd,
    cwd: input.cwd,
    isLeaf: Boolean(input.agent_id?.trim()),
    shell: name === 'PowerShell' || (process.platform === 'win32' && name !== 'Bash') ? 'powershell' : 'bash',
  };
}

/** Claude and Codex accept the same PreToolUse permission response. Silence leaves host policy in control. */
export function render({ decision, reason }) {
  if (decision === 'allow') return null;
  const fields = decision === 'context' ? { additionalContext: reason }
    : { permissionDecision: decision, permissionDecisionReason: reason };
  return { hookSpecificOutput: { hookEventName: 'PreToolUse', ...fields } };
}
