import { parse as common } from '../lib/events.mjs';
export { render } from '../lib/events.mjs';

/** Codex labels even Windows unified exec as Bash. */
export function parse(input) {
  const event = common(input);
  return process.platform === 'win32' ? { ...event, shell: 'powershell' } : event;
}
