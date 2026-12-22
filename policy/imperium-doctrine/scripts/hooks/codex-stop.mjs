import { handle } from './result-gate.mjs';
import { runHook } from './lib/hook-io.mjs';

function stop(input, env) {
  const profile = /^doctrine-([a-z0-9]+(?:-[a-z0-9]+)*)$/.exec(input.agent_type);
  if (!profile || input.hook_event_name !== 'SubagentStop') return null;
  return handle({ ...input, agent_type: 'doctrine:' + profile[1] }, { ...env, DOCTRINE_HOST: 'codex' });
}

/** Validate a Codex Doctrine leaf through the existing bounded SubagentStop gate. */
export async function runResultGate() {
  await runHook('result-gate', stop, { ...process.env, DOCTRINE_HOST: 'codex' });
}
