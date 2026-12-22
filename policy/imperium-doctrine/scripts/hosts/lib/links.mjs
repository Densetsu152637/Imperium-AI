// Link handling shared by the pack builder and the host adapters (DCT-XHOST): resolve a link, and rewrite the links of a Markdown text.
import { posix } from 'node:path';
import { LINK_RE, PLUGIN_ROOT_PREFIX, stripCode } from '../../check-docs/markdown.mjs';

/** Resolve a link target found in `file` to a repository path; null for external, absolute or escaping links. */
export function resolveLink(file, target) {
  if (!target || /^[a-z][a-z0-9+.-]*:/i.test(target) || target.startsWith('//')) return null;
  let rest = target;
  let fromRoot = false;
  if (target.startsWith(PLUGIN_ROOT_PREFIX)) { rest = target.slice(PLUGIN_ROOT_PREFIX.length); fromRoot = true; } else if (target.startsWith('/')) return null;
  const cut = rest.search(/[#?]/);
  const raw = cut < 0 ? rest : rest.slice(0, cut);
  const suffix = cut < 0 ? '' : rest.slice(cut);
  if (raw === '') return { path: file, suffix, fromRoot };
  let p = raw;
  try { p = decodeURIComponent(raw); } catch { /* keep */ }
  const path = posix.normalize(fromRoot ? p : posix.join(posix.dirname(file), p)).replace(/\/$/, '');
  return path.startsWith('..') ? null : { path, suffix, fromRoot };
}

/** A path set that also answers for directories. */
export function knownPaths(files) {
  const set = new Set(files);
  for (const f of files) for (let d = posix.dirname(f); d !== '.' && !set.has(d); d = posix.dirname(d)) set.add(d);
  return set;
}

/**
 * Rewrite the links of one Markdown text. Links in code blocks and code spans are left alone. With `to`, the text is going to
 * live at that path instead of `file` (a generated file built from a source one), so every link to a known file is rewritten
 * relative to `to`, the plugin-root form and the plain relative form alike; same-document `#anchor` links stay as they are.
 * @returns {{ text: string, rewritten: number, unlinked: string[] }} unlinked lists the targets turned into plain text
 */
export function rewriteLinks(text, file, known, { rewriteRoot = true, to = null } = {}) {
  const lines = text.split('\n');
  const stripped = stripCode(text);
  let rewritten = 0;
  const unlinked = [];
  const out = lines.map((line, i) => {
    const s = stripped[i];
    if (s.length !== line.length) return line;
    let cur = line;
    for (const m of [...s.matchAll(LINK_RE)].reverse()) {
      const angle = m[1].startsWith('<');
      const target = angle ? m[1].slice(1, -1) : m[1];
      const res = resolveLink(file, target);
      if (!res) continue;
      const close = m[0].indexOf('](');
      if (!known.has(res.path)) {
        const label = m[0].slice(m[0].startsWith('!') ? 2 : 1, close).trim();
        cur = cur.slice(0, m.index) + (label || `\`${res.path}\``) + cur.slice(m.index + m[0].length);
        unlinked.push(target);
      } else if (to ? !target.startsWith('#') : res.fromRoot && rewriteRoot) {
        const rel = posix.relative(posix.dirname(to ?? file), res.path) || posix.basename(res.path);
        const at = m.index + m[0].indexOf(m[1], close + 2);
        cur = cur.slice(0, at) + (angle ? `<${rel}${res.suffix}>` : `${rel}${res.suffix}`) + cur.slice(at + m[1].length);
        rewritten += 1;
      }
    }
    return cur;
  });
  return { text: out.join('\n'), rewritten, unlinked };
}
