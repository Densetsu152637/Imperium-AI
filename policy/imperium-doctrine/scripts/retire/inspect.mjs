// Read-only checks of the worktree retire step: the worktree list, whether a worktree holds only build output, and
// proof that its head is safe elsewhere. Every git call goes through `run(cmd, args, { cwd })`, which returns
// { ok, out } (the merge train's tryRun shape), so tests and the merge train can supply their own.
import path from 'node:path';

/** Ignored directory names that are disposable build or test output; any other ignored file blocks retirement. */
export const BUILD_DIRS = new Set([
  'target', 'node_modules', '.next', 'dist', 'build', 'out', 'coverage', '.turbo', '.parcel-cache', '.vite',
  'test-results', 'playwright-report', '__pycache__', '.pytest_cache', '.mypy_cache', '.ruff_cache', '.nyc_output',
]);

/** A path in the form git prints (forward slashes, no trailing slash), compared case-insensitively on Windows. */
export function samePath(a, b) {
  const norm = (p) => path.resolve(String(p)).replace(/\\/g, '/').replace(/\/+$/, '');
  return process.platform === 'win32' ? norm(a).toLowerCase() === norm(b).toLowerCase() : norm(a) === norm(b);
}

/** True when `inner` is `outer` or lies inside it. */
export function isInside(inner, outer) {
  const rel = path.relative(path.resolve(outer), path.resolve(inner));
  return rel === '' || (!rel.startsWith('..') && !path.isAbsolute(rel));
}

/** Parse `git worktree list --porcelain`: [{ path, head, branch, locked, prunable, primary }]. */
export function parseWorktrees(text) {
  return String(text).split(/\r?\n\r?\n/).filter((b) => b.trim()).map((block, i) => {
    const lines = block.split(/\r?\n/).map((l) => l.trim());
    const value = (key) => lines.find((l) => l === key || l.startsWith(`${key} `))?.slice(key.length + 1) ?? null;
    const branch = value('branch');
    return {
      path: value('worktree'),
      head: value('HEAD'),
      branch: branch ? branch.replace(/^refs\/heads\//, '') : null,
      locked: lines.some((l) => l === 'locked' || l.startsWith('locked ')),
      prunable: lines.some((l) => l === 'prunable' || l.startsWith('prunable ')),
      primary: i === 0,
    };
  });
}

/** The worktrees of the repository that `anyCheckout` belongs to. */
export function listWorktrees(run, anyCheckout) {
  const r = run('git', ['worktree', 'list', '--porcelain'], { cwd: anyCheckout });
  return r.ok ? { ok: true, value: parseWorktrees(r.out) } : { ok: false, error: `git worktree list failed: ${r.out}` };
}

/** Classify `git status --porcelain --untracked-files=all --ignored` output: build output names, and anything else. */
export function classifyStatus(text) {
  const build = new Set();
  const other = [];
  for (const line of String(text).split(/\r?\n/).filter((l) => l.trim())) {
    const m = /^!!\s+(.*)$/.exec(line.trim());
    const segs = m ? m[1].replace(/^"|"$/g, '').split('/').filter(Boolean) : [];
    const hit = segs.find((s) => BUILD_DIRS.has(s));
    if (hit) build.add(hit);
    else other.push(line.trim());
  }
  return { build: [...build].sort(), other };
}

/**
 * Proof that a worktree's head is safe without it, in order: it is a merged PR's head the caller passed, it is an
 * ancestor of the integration ref, a freshly fetched remote-tracking ref contains it, or gh reports a merged PR with
 * that head for the branch. Returns { ok, value: proof } or { ok: false, error }.
 */
export function proveSafe(run, wt, opts) {
  if (opts.mergedHeads?.has(wt.head)) return { ok: true, value: `head ${wt.head.slice(0, 12)} is a merged PR head` };
  const cwd = opts.repo;
  if (opts.integration && run('git', ['merge-base', '--is-ancestor', wt.head, opts.integration], { cwd }).ok) {
    return { ok: true, value: `head is in ${opts.integration}` };
  }
  if (opts.remoteFresh) {
    const r = run('git', ['branch', '-r', '--contains', wt.head], { cwd });
    const refs = r.ok ? r.out.split(/\r?\n/).map((l) => l.trim()).filter((l) => l && !l.includes('->')) : [];
    if (refs.length) return { ok: true, value: `head is pushed (${refs[0]})` };
  }
  if (opts.useGh && wt.branch) {
    const r = run('gh', ['pr', 'list', '--state', 'merged', '--head', wt.branch, '--json', 'headRefOid', '--jq', '.[].headRefOid'], { cwd });
    if (r.ok && r.out.split(/\s+/).includes(wt.head)) return { ok: true, value: `head is the head of a merged PR of ${wt.branch}` };
  }
  return { ok: false, error: 'head is not merged or pushed' };
}
