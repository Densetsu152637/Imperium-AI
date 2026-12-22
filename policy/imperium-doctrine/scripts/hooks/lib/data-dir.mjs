import os from 'node:os';
import path from 'node:path';

export const PLUGIN_DIR_ID = 'doctrine-imperium-doctrine';

/** Resolve the shared state tree without creating it. Existing Claude installs retain their default. */
export function dataDir(env = process.env) {
  if (env.DOCTRINE_DATA_DIR || env.CLAUDE_PLUGIN_DATA) return env.DOCTRINE_DATA_DIR || env.CLAUDE_PLUGIN_DATA;
  return ['claude', 'claude-code'].includes(env.DOCTRINE_HOST || 'claude')
    ? path.join(os.homedir(), '.claude', 'plugins', 'data', PLUGIN_DIR_ID)
    : path.join(os.homedir(), '.doctrine');
}
