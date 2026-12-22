// Run one shell command with a deadline. On timeout the whole process tree is killed (taskkill /T on Windows, the
// process group elsewhere), so a check can never hang the caller. Resolves, never rejects.
import { spawn } from 'node:child_process';

const MAX_CAPTURE = 64 * 1024;
const IS_WINDOWS = process.platform === 'win32';

function killTree(child) {
  if (!child.pid) return;
  if (IS_WINDOWS) {
    const k = spawn('taskkill', ['/pid', String(child.pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true });
    k.on('error', () => child.kill());
    return;
  }
  try {
    process.kill(-child.pid, 'SIGKILL');
  } catch {
    child.kill('SIGKILL');
  }
}

/**
 * Run `cmd` through the shell. Resolves { exit, stdout, stderr, timedOut, startError }; stdout and stderr keep their
 * first 64 KiB.
 * @param {string} cmd
 * @param {{ timeoutMs: number, cwd?: string }} opts
 */
export function runCommand(cmd, { timeoutMs, cwd }) {
  return new Promise((resolve) => {
    const out = { stdout: '', stderr: '' };
    let settled = false;
    let timedOut = false;
    const finish = (r) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve({ stdout: out.stdout, stderr: out.stderr, timedOut, startError: null, exit: null, ...r });
    };
    let child;
    try {
      child = spawn(cmd, { shell: true, cwd, windowsHide: true, detached: !IS_WINDOWS, stdio: ['ignore', 'pipe', 'pipe'] });
    } catch (e) {
      resolve({ stdout: '', stderr: '', timedOut: false, startError: String(e?.message ?? e), exit: null });
      return;
    }
    const keep = (key) => (chunk) => {
      if (out[key].length < MAX_CAPTURE) out[key] = (out[key] + chunk.toString('utf8')).slice(0, MAX_CAPTURE);
    };
    child.stdout.on('data', keep('stdout'));
    child.stderr.on('data', keep('stderr'));
    child.on('error', (e) => finish({ startError: String(e?.message ?? e) }));
    child.on('close', (code) => finish({ exit: code }));
    const timer = setTimeout(() => {
      timedOut = true;
      killTree(child);
      child.stdout.destroy();
      child.stderr.destroy();
      finish({});
    }, timeoutMs);
  });
}
