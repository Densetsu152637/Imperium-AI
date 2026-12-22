import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { LINK_RE, collectAnchors, stripCode } from '../../check-docs/markdown.mjs';
import { knownPaths, resolveLink } from './links.mjs';
import { LOCK_NAME, packaged, renderPackage } from './pack.mjs';

const forbidden = /\$\{CLAUDE_PLUGIN_(?:ROOT|DATA)\}|subagent_type|SendMessage|TaskStop|mcp__|Lane: claude\.|SessionStart hook|the Skill tool|\(Claude lane\)/;

function instruction(path, bytes) {
  const text = bytes.toString().replaceAll('\r\n', '\n');
  if (path.endsWith('.md')) return text;
  if (!path.endsWith('.toml')) return null;
  const field = /^developer_instructions = (".*")$/m.exec(text);
  if (!field) return '';
  return JSON.parse(field[1]);
}

function linkProblems(line, file, paths, anchors) {
  const problems = [];
  for (const match of line.matchAll(LINK_RE)) {
    const raw = match[1].replace(/^<|>$/g, '');
    if (!raw || /^[a-z][a-z0-9+.-]*:|^\/\//i.test(raw)) continue;
    const target = resolveLink(file, raw);
    if (!target || !paths.has(target.path)) {
      problems.push(`unresolved link ${raw}`);
      continue;
    }
    const anchor = target.suffix.split('#')[1];
    if (anchor && anchors.has(target.path) && !anchors.get(target.path).has(anchor)) problems.push(`unknown anchor ${raw}`);
  }
  return problems;
}

/** Check the package's Markdown and generated agent instructions against the paths actually present. */
export function lintInstructions(host, contents) {
  const paths = knownPaths([...contents.keys()]);
  const docs = [...contents].map(([file, bytes]) => [file, instruction(file, bytes)]).filter(([, text]) => text !== null);
  const anchors = new Map(docs.map(([file, text]) => [file, collectAnchors(text)]));
  const problems = [host.entry.file, host.doc, 'workflows/AGENTS.root.md', 'workflows/AGENTS.leaf.md']
    .filter((file) => !contents.has(file)).map((file) => `missing ${file}`);
  for (const [file, text] of docs) {
    if (!text.trim()) problems.push(`${file}: empty instructions`);
    const bad = forbidden.exec(text);
    if (bad && file !== host.doc) problems.push(`${file}: unexpected ${bad[0]}`);
    stripCode(text).forEach((line, i) => {
      for (const p of linkProblems(line, file, paths, anchors)) problems.push(`${file}:${i + 1}: ${p}`);
    });
  }
  return problems.map((p) => `${host.id}: ${p}`);
}

/** Lint a built directory by its lock identity or render fresh packages in memory. */
export function lintPackages(hosts, root, dir) {
  const portable = hosts.filter((h) => h.entry.mode !== 'plugin');
  if (!dir) return portable.flatMap((h) => lintInstructions(h, renderPackage(h, { root }).contents));
  const { host } = JSON.parse(readFileSync(join(dir, LOCK_NAME), 'utf8'));
  const selected = portable.find((h) => h.id === host);
  if (!selected) return [`expected a selected non-Claude host, got ${host}`];
  const contents = new Map(packaged(dir).map((file) => [file, readFileSync(join(dir, file))]));
  return lintInstructions(selected, contents);
}
