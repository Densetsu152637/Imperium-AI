// The pack builder (DCT-XHOST XH4): builds one package per host from the core plus the host registry.
//   selection  a file is packaged when its lane is core or the host's lane (or it is in the registry `include` list,
//              or it is a runtime file such as the personalities), unless the registry `exclude` list names it (F32)
//   rewrite    for hosts that do not load a Claude plugin, a `${CLAUDE_PLUGIN_ROOT}/x` link becomes a relative link, and
//              a link to a file the package does not hold becomes plain text, so no packaged link points nowhere
//   adapters   per-host generated files (the skill stubs of the generic adapter), see scripts/hosts/adapters
//   lock       generated.lock lists the SHA-256 of every packaged file; verifyLock checks a package against it
// Claude Code installs read the plugin tree itself, so its package is the lane selection copied byte for byte.
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { listFiles } from '../../check-docs/files.mjs';
import { laneOf } from '../../check-docs/lanes.mjs';
import { adapterFiles } from '../adapters/index.mjs';
import { knownPaths, rewriteLinks } from './links.mjs';
import { inPackage } from './registry.mjs';
import { portableText } from './portable-text.mjs';

export { knownPaths, resolveLink, rewriteLinks } from './links.mjs';

export const LOCK_NAME = 'generated.lock';
/** Shared runtime paths that every package carries, including scripts whose default lane is Claude. */
const RUNTIME = [
  'LICENSE',
  'personalities',
  'scripts/context.mjs',
  'scripts/context',
  'scripts/hooks/context-hint.mjs',
  'scripts/hooks/context-output.mjs',
  'scripts/hooks/context-restore.mjs',
  'scripts/pursue/result.mjs',
  'scripts/pursue/ledger.mjs',
  'scripts/pursue/ledger-seed.mjs',
  'scripts/pursue-ledger.mjs',
  'scripts/pursue-checkin.mjs',
  'scripts/pursue/check-in',
];

export const sha256 = (buf) => createHash('sha256').update(buf).digest('hex');
const under = (list, p) => list.some((e) => p === e || p.startsWith(`${e}/`));

/** The repository files of `host`'s package, as root-relative posix paths, plus include entries that matched nothing. */
export function selectFiles(host, root) {
  const files = listFiles(root);
  const chosen = files.filter((f) => {
    const lane = () => (under(RUNTIME, f) ? 'core' : laneOf(f, f.endsWith('.md') ? readFileSync(join(root, f), 'utf8') : null));
    return inPackage(host, f, lane);
  });
  const missingInclude = host.package.include.filter((e) => !files.some((f) => f === e || f.startsWith(`${e}/`)));
  return { files: chosen.sort(), missingInclude };
}

/** Build the package of `host` into `<out>/<host.id>`; returns { dir, lock }. Refuses to clear a directory it did not make. */
export function buildPackage(host, { root, out, tiers = null }) {
  const dir = join(out, host.id);
  if (existsSync(dir)) {
    if (!existsSync(join(dir, LOCK_NAME))) throw new Error(`${dir} exists and is not a generated package (no ${LOCK_NAME}); refusing to clear it`);
    rmSync(dir, { recursive: true, force: true });
  }
  const { contents, metadata } = renderPackage(host, { root, tiers });
  const hashes = {};
  for (const path of [...contents.keys()].sort()) {
    const target = join(dir, path);
    mkdirSync(dirname(target), { recursive: true });
    writeFileSync(target, contents.get(path));
    hashes[path] = sha256(contents.get(path));
  }
  const lock = { ...metadata, files: hashes };
  writeFileSync(join(dir, LOCK_NAME), `${JSON.stringify(lock, null, 2)}\n`);
  return { dir, lock };
}

/** Render the exact package bytes and lock metadata without writing a build directory. */
export function renderPackage(host, { root, tiers = null }) {
  const { files, missingInclude } = selectFiles(host, root);
  const plugin = host.entry.mode === 'plugin';
  const contents = new Map(files.map((path) => {
    const bytes = readFileSync(join(root, path));
    return [path, !plugin && path.endsWith('.md') ? Buffer.from(portableText(bytes.toString(), path, host)) : bytes];
  }));
  const generated = [];
  for (const [path, body] of adapterFiles(host, contents, { root, tiers })) { contents.set(path, Buffer.from(body, 'utf8')); generated.push(path); }
  const known = knownPaths([...contents.keys()]);
  const unlinked = [];
  let rewritten = 0;
  if (!plugin) {
    for (const [path, buf] of contents) {
      if (!path.endsWith('.md')) continue;
      const r = rewriteLinks(buf.toString('utf8'), path, known);
      if (r.text === buf.toString('utf8')) continue;
      contents.set(path, Buffer.from(r.text, 'utf8'));
      rewritten += r.rewritten;
      for (const t of r.unlinked) unlinked.push({ file: path, target: t.replace('${CLAUDE_PLUGIN_ROOT}/', '') });
    }
  }
  const metadata = { schema: 'doctrine-pack/1', host: host.id, status: host.status, rewritten, unlinked, generated: generated.sort(), missingInclude };
  return { contents, metadata };
}

/** Packaged files under `dir` as posix paths, the lock file excluded. */
export function packaged(dir) {
  const out = [];
  const walk = (d, prefix) => {
    for (const e of readdirSync(d, { withFileTypes: true })) {
      const rel = prefix ? `${prefix}/${e.name}` : e.name;
      if (e.isDirectory()) walk(join(d, e.name), rel);
      else if (rel !== LOCK_NAME) out.push(rel);
    }
  };
  walk(dir, '');
  return out.sort();
}

/** Check a package directory against its generated.lock; returns a list of problems, empty when it matches. */
export function verifyLock(dir) {
  const lockFile = join(dir, LOCK_NAME);
  if (!existsSync(lockFile)) return [`${LOCK_NAME}: missing`];
  const lock = JSON.parse(readFileSync(lockFile, 'utf8'));
  const problems = [];
  for (const [path, hash] of Object.entries(lock.files)) {
    const file = join(dir, path);
    if (!existsSync(file)) problems.push(`${path}: listed in the lock but missing`);
    else if (sha256(readFileSync(file)) !== hash) problems.push(`${path}: hash differs from the lock`);
  }
  for (const path of packaged(dir)) if (!(path in lock.files)) problems.push(`${path}: not in the lock`);
  return problems;
}
