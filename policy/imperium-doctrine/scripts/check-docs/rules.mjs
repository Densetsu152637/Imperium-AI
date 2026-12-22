// Rule 11 of the docs checker: each normative sentence of the rules baseline stays reachable from the entrances;
// also builds that baseline (--write-rules-baseline).
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { dirname, join, relative, resolve } from 'node:path';
import { CONFIG } from './config.mjs';
import { listFiles, toPosix } from './files.mjs';
import { LINK_RE, linkRel, normalizeRule, normativeSentences, roleOf, stripCode } from './markdown.mjs';
import { collectSkills } from './skills.mjs';

/** Files that hold rules: reachable entrances, skill bodies, agent bodies and any reachable file with a Role line. */
function ruleFiles(reach, read) {
  return [...reach].filter((f) => f.endsWith('.md') && (CONFIG.ruleEntrances.includes(f)
    || /^skills\/[^/]+\/SKILL\.md$/.test(f)
    || new RegExp(`^${CONFIG.agentsDir}/[^/]+\\.md$`).test(f)
    || roleOf(read(f)) !== null)).sort();
}

/** Files reachable from the entrances through Markdown links, `@` import lines, skill names and agent names. */
function reachable(root, has, read, skills) {
  const seen = new Set();
  const queue = CONFIG.ruleEntrances.filter(has);
  const visit = (f) => { if (f && has(f) && !seen.has(f)) { seen.add(f); queue.push(f); } };
  for (const f of queue) seen.add(f);
  while (queue.length) {
    const f = queue.shift();
    if (!f.endsWith('.md')) continue;
    const text = read(f);
    for (const line of stripCode(text)) for (const m of line.matchAll(LINK_RE)) visit(linkRel(root, f, m[1]));
    for (const m of text.matchAll(/^\s*@(\S.*)$/gm)) visit(toPosix(relative(root, resolve(root, dirname(f), m[1].trim().replace(/\\ /g, ' ')))));
    for (const m of text.matchAll(/doctrine:([a-z0-9]+(?:-[a-z0-9]+)*)/g)) {
      visit(skills.get(m[1])?.file);
      visit(`${CONFIG.agentsDir}/${m[1]}.md`);
    }
  }
  return seen;
}

/** Counts of each normative sentence in the reachable rule files, overall and per file. */
function countSentences(repo) {
  const have = new Map();
  const haveIn = new Map();
  for (const f of ruleFiles(reachable(repo.root, repo.has, repo.read, repo.skills), repo.read)) {
    for (const t of normativeSentences(repo.read(f))) {
      have.set(t, (have.get(t) ?? 0) + 1);
      haveIn.set(`${f}\u0000${t}`, (haveIn.get(`${f}\u0000${t}`) ?? 0) + 1);
    }
  }
  return { have, haveIn };
}

/** Baseline sentences grouped by normalised text, each with the files that list it (one per occurrence). */
function groupBaseline(rules) {
  const groups = new Map();
  for (const r of rules) {
    const t = normalizeRule(r?.text ?? '');
    if (!t) continue;
    if (!groups.has(t)) groups.set(t, []);
    groups.get(t).push(String(r.file ?? CONFIG.rulesBaseline));
  }
  return groups;
}

/** Report a sentence the reachable files hold fewer times than the baseline lists it. */
function reportMissing(repo, t, srcs, found, haveIn) {
  // Attribute the loss to a baseline file that now holds fewer copies than it did.
  const want = new Map();
  for (const s of srcs) want.set(s, (want.get(s) ?? 0) + 1);
  const file = [...want].find(([s, n]) => (haveIn.get(`${s}\u0000${t}`) ?? 0) < n)?.[0] ?? srcs[0];
  const shown = t.length > 140 ? `${t.slice(0, 137)}...` : t;
  repo.add('error', file, 1, `rule reachable from ${CONFIG.ruleEntrances.join(' or ')} ${found} of ${srcs.length} time(s) (edit ${CONFIG.rulesBaseline} in the same commit if intended): "${shown}"`);
}

/**
 * Rule 11: whole normalised sentences, counted. A sentence the baseline lists n times must occur n times in the
 * reachable rule files, so deleting one copy of a repeated rule fails and a short rule cannot match inside a longer
 * sentence.
 */
export function checkRules(repo) {
  if (!repo.has(CONFIG.rulesBaseline)) return;
  let baseline = null;
  try { baseline = JSON.parse(repo.read(CONFIG.rulesBaseline)); } catch (e) { repo.add('error', CONFIG.rulesBaseline, 1, `invalid JSON: ${e.message}`); }
  if (!baseline) return;
  if (!Array.isArray(baseline.rules)) { repo.add('error', CONFIG.rulesBaseline, 1, '`rules` must be an array'); return; }
  const { have, haveIn } = countSentences(repo);
  for (const [t, srcs] of groupBaseline(baseline.rules)) {
    const found = have.get(t) ?? 0;
    if (found < srcs.length) reportMissing(repo, t, srcs, found, haveIn);
  }
}

/**
 * The rules baseline for the current tree: normative sentences of every instruction file reachable from the
 * entrances. Only files an agent can reach hold rules; a human-only overview does not. A sentence that occurs n
 * times is listed n times, each with the file it occurs in.
 * @param {string} root checkout directory
 * @returns {{ description: string, source: string | null, rules: { file: string, text: string }[] }}
 */
export function buildRulesBaseline(root) {
  const all = listFiles(root).map(toPosix);
  const fileSet = new Set(all);
  const has = (f) => fileSet.has(f);
  const read = (f) => readFileSync(join(root, f), 'utf8').replace(/\r\n/g, '\n');
  const skills = collectSkills(all, read);
  const rules = [];
  for (const f of ruleFiles(reachable(root, has, read, skills), read)) {
    for (const text of normativeSentences(read(f))) rules.push({ file: f, text });
  }
  let source = null;
  try { source = execFileSync('git', ['rev-parse', '--short', 'HEAD'], { cwd: root, stdio: ['ignore', 'pipe', 'ignore'] }).toString().trim(); } catch { /* not a checkout */ }
  return { description: 'Normative sentences (never, must, only, always, do not) of the instruction files; scripts/check-docs.mjs fails when one is no longer reachable from the entrances. Regenerate with --write-rules-baseline and commit the diff with the rule change it records.', source, rules };
}
