// Rule 12 of the docs checker: every skill has an eval case or a reasoned exemption in evals/README.md.
import { CONFIG } from './config.mjs';
import { section } from './markdown.mjs';

/** Exemption table rows (skill name to line number); a row without a reason is reported. */
function readExemptions(repo) {
  const exempt = new Map();
  const sec = section(repo.read(CONFIG.evalsReadme), CONFIG.evalsExemptHeading);
  if (!sec) { repo.add('error', CONFIG.evalsReadme, 1, `"## ${CONFIG.evalsExemptHeading}" section missing`); return exempt; }
  sec.lines.forEach((l, i) => {
    const m = /^\|\s*`([a-z0-9-]+)`\s*\|\s*(.*?)\s*\|\s*$/.exec(l);
    if (!m) return;
    if (!m[2]) repo.add('error', CONFIG.evalsReadme, sec.start + i + 1, `exemption for "${m[1]}" has no reason`);
    exempt.set(m[1], sec.start + i + 1);
  });
  return exempt;
}

/** Rule 12: eval coverage. */
export function checkEvals(repo) {
  if (!repo.has(CONFIG.evalsReadme)) return;
  const exempt = readExemptions(repo);
  const covered = (n) => repo.has(`evals/${n}-skill/prompt.md`);
  for (const s of repo.skills.values()) {
    if (!covered(s.name) && !exempt.has(s.name)) repo.add('error', s.file, 1, `skill "${s.name}" has no evals/${s.name}-skill case and no exemption in ${CONFIG.evalsReadme}`);
  }
  for (const [n, ln] of exempt) {
    if (!repo.skills.has(n)) repo.add('error', CONFIG.evalsReadme, ln, `exemption for unknown skill "${n}"`);
    else if (covered(n)) repo.add('error', CONFIG.evalsReadme, ln, `exemption for "${n}", which has an evals/${n}-skill case: remove the exemption`);
  }
}
