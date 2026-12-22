// The Google Antigravity adapter (DCT-XHOST XH7). Documented formats, unverified against a live host (offline build): rules
// load from `AGENTS.md`, skills from `.agents/skills`, custom agents are Markdown files with frontmatter under
// `.agents/agents`. Hooks exist in the host but the hook seam is deferred (XH5), so every guard is a text rule.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { knownPaths } from '../lib/links.mjs';
import { googleAgentMarkdown, googleTierProblems } from './google.mjs';

const AGENT_RE = /^agents\/([^/]+)\.md$/;
/** Antigravity truncates a rules file past 24,000 bytes (https://antigravity.google/docs/rules.md, recorded in Imperium-Research docs/doctrine/plans/xhost-research/DCT-XHOST-research-gemini.md). */
export const RULES_CAP_BYTES = 24000;

/** A Doctrine-only index of the package (not an Antigravity format; the host does not read it). */
function manifest(host, root) {
  const claude = JSON.parse(readFileSync(join(root, '.claude-plugin/plugin.json'), 'utf8'));
  return `${JSON.stringify({
    name: 'doctrine',
    version: claude.version,
    description: 'Imperium Doctrine for Google Antigravity: rules, workflow skills and doctrine agents (unverified offline build).',
    rules: host.entry.file,
    skills: host.skills.roots,
    agents: host.agents.dir,
  }, null, 2)}\n`;
}

/** Yield [path, text] for every file the Antigravity adapter generates. */
export function* antigravityFiles(host, contents, { root, tiers = null } = {}) {
  const problems = googleTierProblems(tiers);
  if (problems.length) throw new Error(`tier overrides: ${problems.join('; ')}`);
  const known = knownPaths([...contents.keys()]);
  for (const [path, buf] of [...contents].sort(([a], [b]) => (a < b ? -1 : 1))) {
    const m = AGENT_RE.exec(path);
    if (!m) continue;
    const to = `${host.agents.dir}/doctrine-${m[1]}.md`;
    yield [to, googleAgentMarkdown(m[1], buf.toString('utf8'), tiers, 'scripts/hosts/adapters/antigravity.mjs', { from: path, to, known })];
  }
  if (host.package.manifest && root) yield [host.package.manifest, manifest(host, root)];
}
