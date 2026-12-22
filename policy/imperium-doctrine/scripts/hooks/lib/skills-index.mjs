// Skills index for the SessionStart hook: one line per doctrine skill, read from each skills/<dir>/SKILL.md
// frontmatter (the same name and description the host lists). The host's skill listing has a character budget;
// over it, plugin skills are ranked by the user's past use and the rest are listed by name only, so a doctrine
// skill that was never used gets no description and is never chosen. This index makes the triggers independent of
// that ranking. Skills come from the installed plugin root (what the Skill tool serves), not from workflowDir.
import fs from 'node:fs';
import path from 'node:path';
import { pluginRoot } from './hook-io.mjs';

const fwd = (p) => String(p ?? '').replace(/\\/g, '/').replace(/\/+$/, '');

/** A YAML scalar: plain, "double-quoted" (JSON escapes) or 'single-quoted' ('' is a quote), with an optional trailing
 * comment. Whitespace runs (newlines included) become one space, so each skill stays on one line. Else null. */
export function yamlScalar(raw) {
  const v = String(raw ?? '').trim();
  if (!v || /^[>|]/.test(v)) return null;
  let s = null;
  if (v.startsWith('"')) {
    const m = /^("(?:[^"\\]|\\.)*")\s*(?:#.*)?$/.exec(v);
    try {
      s = m ? JSON.parse(m[1]) : null;
    } catch {
      s = null;
    }
  } else if (v.startsWith("'")) {
    const m = /^'((?:[^']|'')*)'\s*(?:#.*)?$/.exec(v);
    s = m ? m[1].replace(/''/g, "'") : null;
  } else {
    s = v.replace(/\s+#.*$/, '');
  }
  return typeof s === 'string' && s.trim() ? s.replace(/\s+/g, ' ').trim() : null;
}

/** { name, description } from a SKILL.md text's frontmatter, or null when there is no frontmatter. Indented lines
 * after a key continue its value (a plain multi-line scalar). */
export function frontmatter(text) {
  const lines = String(text).replace(/^\uFEFF/, '').split(/\r?\n/);
  if (lines[0]?.trim() !== '---') return null;
  const raw = {};
  let key = null;
  for (let i = 1; i < lines.length; i++) {
    const line = lines[i];
    if (line.trim() === '---') {
      const out = {};
      for (const k of Object.keys(raw)) out[k] = yamlScalar(raw[k]);
      return out;
    }
    const m = /^([A-Za-z_][\w-]*):\s*(.*)$/.exec(line);
    if (m) {
      key = (m[1] === 'name' || m[1] === 'description') && !(m[1] in raw) ? m[1] : null;
      if (key) raw[key] = m[2];
    } else if (key && /^\s+\S/.test(line) && !/^[>|]/.test(raw[key].trim())) {
      raw[key] += ` ${line.trim()}`;
    } else if (line.trim()) {
      key = null;
    }
  }
  return null;
}

/** The plugin's skills, sorted by name: [{ name, description }] (description may be null). */
export function listSkills(env = process.env) {
  const dir = path.join(pluginRoot(env), 'skills');
  let entries;
  try {
    entries = fs.readdirSync(dir, { withFileTypes: true }).filter((d) => d.isDirectory());
  } catch {
    return [];
  }
  const skills = [];
  for (const d of entries) {
    let fm;
    try {
      fm = frontmatter(fs.readFileSync(path.join(dir, d.name, 'SKILL.md'), 'utf8'));
    } catch {
      continue;
    }
    if (!fm) continue;
    skills.push({ name: fm.name || d.name, description: fm.description || null });
  }
  return skills.sort((a, b) => a.name.localeCompare(b.name));
}

/** The plugin's saved workflow names, sorted: each workflows/*.js `export const meta` is a pure literal whose `name`
 * is read here (the meta closes with a `}` at line start). Files without a meta name are skipped. */
export function listWorkflows(env = process.env) {
  const dir = path.join(pluginRoot(env), 'workflows');
  let files;
  try {
    files = fs.readdirSync(dir).filter((f) => f.endsWith('.js')).sort();
  } catch {
    return [];
  }
  const names = [];
  for (const f of files) {
    let text;
    try {
      text = fs.readFileSync(path.join(dir, f), 'utf8');
    } catch {
      continue;
    }
    const m = /export const meta = \{([\s\S]*?)\n\}/.exec(text);
    const name = m && /\bname:\s*'([^']+)'/.exec(m[1]);
    if (name) names.push(name[1]);
  }
  return names.sort((x, y) => x.localeCompare(y));
}

/** Saved workflows that run as routine procedures without a trigger word. Names only; a workflow not listed here is a
 * feature swarm. Keep this in step with the Procedure workflows section of guides/workflow-scripts.md. */
export const PROCEDURE_WORKFLOWS = ['capture-rule', 'debug-failure', 'digest-links', 'fix-round', 'implement-node', 'inspect-media', 'land-chain', 'memory-prune', 'migrate', 'plan-check', 'pr-backlog-sweep', 'release-gates', 'review-changes', 'review-fix', 'roadmap-sync', 'salvage-leaf', 'security-assess', 'shepherd-local', 'triage-ci', 'upgrade-deps', 'validate-queue', 'walk-journeys'];

const HEAD = '[Imperium Doctrine skills index] Root only; subagents ignore this message. The host may show skills by name only. Load matching skills with the Skill tool.';

/** The skills part: { full, pointer } or null when the plugin has no readable skills. */
export function buildSkillsPart(env = process.env) {
  const skills = listSkills(env);
  if (skills.length === 0) return null;
  const lines = skills.map((s) => `- doctrine:${s.name}${s.description ? `: ${s.description}` : ''}`);
  const workflows = listWorkflows(env);
  // Routine procedure workflows run without a trigger word; every other saved workflow is a feature swarm and needs one
  // (guides/workflow-scripts.md). Unlisted names default to feature swarm, so a new script fails closed.
  const procedure = workflows.filter((n) => PROCEDURE_WORKFLOWS.includes(n));
  const swarm = workflows.filter((n) => !PROCEDURE_WORKFLOWS.includes(n));
  if (procedure.length) lines.push(`Procedure (no trigger word): ${procedure.join(', ')}.`);
  if (swarm.length) lines.push(`Swarm (trigger word): ${swarm.join(', ')}.`);
  const dir = `${fwd(pluginRoot(env))}/skills`;
  return {
    full: `${HEAD}\n${lines.join('\n')}`,
    pointer: `${HEAD}\nThe index is too large to inject here: read the name and description lines of each ${dir}/*/SKILL.md before choosing skills.`,
  };
}
