// Skill stubs (DCT-XHOST generic adapter). A host that scans a skill root other than `skills` (such as `.agents/skills`)
// gets one stub per skill: the same name and description, and a body that sends the agent to the real skill file, which
// stays in `skills/` so its relative links keep working.
import { posix } from 'node:path';
import { frontmatterObject } from '../lib/frontmatter.mjs';

const SKILL_RE = /^skills\/([^/]+)\/SKILL\.md$/;

/** Yield [path, text] for every stub of `host`; no stubs when every skill root is `skills`. */
export function* skillStubs(host, contents) {
  const roots = host.skills.roots.filter((r) => r !== 'skills');
  for (const [path, buf] of [...contents].sort(([a], [b]) => (a < b ? -1 : 1))) {
    const m = SKILL_RE.exec(path);
    if (!m) continue;
    const fm = frontmatterObject(buf.toString('utf8'));
    const name = fm.name || m[1];
    const description = fm.description || `Doctrine skill ${name}`;
    for (const root of roots) {
      const stub = posix.join(root, m[1], 'SKILL.md');
      const link = posix.relative(posix.dirname(stub), path);
      yield [stub, [
        '---',
        `name: ${name}`,
        `description: ${JSON.stringify(description)}`,
        '---',
        '',
        `# ${name}`,
        '',
        `This is a generated stub. The skill is [${path}](${link}): read that file in full and follow it, resolving its relative links from its own location.`,
        '',
      ].join('\n')];
    }
  }
}
