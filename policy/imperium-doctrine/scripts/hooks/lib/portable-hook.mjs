import { Worker } from 'node:worker_threads';
import { render } from './events.mjs';

const ADAPTERS = {
  codex: () => import('../hosts/codex.mjs'),
  antigravity: () => import('../hosts/antigravity.mjs'),
  claude: () => import('../hosts/claude.mjs'),
};
const FAULT = { decision: 'deny', reason: 'DOCTRINE-DENY:guard-error: Shell guard failed or timed out.' };

// The parser runs synchronously. A timer in its own thread could never interrupt a stalled parse.
async function isolatedGuard(event, signal) {
  const worker = new Worker(new URL('./guard-worker.mjs', import.meta.url), { workerData: event });
  try {
    return await new Promise((resolve) => {
      signal.addEventListener('abort', () => resolve(FAULT), { once: true });
      worker.once('message', resolve);
      worker.once('error', () => resolve(FAULT));
      worker.once('exit', () => resolve(FAULT));
    });
  } finally {
    await worker.terminate();
  }
}

/** Run a matched shell guard and render faults using the host's blocking protocol. */
export async function portableHook(host, input, guard = isolatedGuard, timeoutMs = 5000) {
  const fallback = host === 'antigravity' ? FAULT : render(FAULT);
  const controller = new AbortController();
  let timer;
  try {
    if (!Object.hasOwn(ADAPTERS, host) || !input) return fallback;
    const adapter = await ADAPTERS[host]();
    const event = adapter.parse(input);
    if (!event.event && !(input.hook_event_name || input.hookEventName)) return fallback;
    if (event.event !== 'pre_tool') return null;
    if (event.tool !== 'shell') return event.tool ? null : fallback;
    const deadline = new Promise((resolve) => { timer = setTimeout(() => resolve(FAULT), timeoutMs); });
    return adapter.render(await Promise.race([guard(event, controller.signal), deadline]));
  } catch {
    return fallback;
  } finally {
    clearTimeout(timer);
    controller.abort();
  }
}
