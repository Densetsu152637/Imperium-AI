// Rule 17 of the docs checker: the swarm trigger lexicon (orchestrations/triggers.json) agrees with the Opt-in and
// Intensity ladder sections of skills/swarm/SKILL.md. The comparison lives in scripts/swarm-lexicon.mjs; this rule
// only reads the two files and reports each disagreement as an error on the lexicon file.
import { CONFIG } from './config.mjs';
import { lexiconFindings, parseLexicon } from '../swarm-lexicon.mjs';

export const SWARM_SKILL = 'skills/swarm/SKILL.md';

/**
 * Repository rule: the lexicon must exist wherever the swarm skill ships, and must agree with it. A tree with neither
 * file has no swarm to check, so it passes; deleting only the lexicon fails here rather than turning the rule off.
 */
export function checkSwarmLexicon(repo) {
  const file = CONFIG.swarmLexicon;
  if (!repo.has(file)) {
    if (repo.has(SWARM_SKILL)) repo.add('error', file, 1, `${file} is missing: ${SWARM_SKILL} needs its trigger lexicon`);
    return;
  }
  const { lexicon, error } = parseLexicon(repo.read(file));
  if (error) { repo.add('error', file, 1, error); return; }
  if (!repo.has(SWARM_SKILL)) { repo.add('error', file, 1, `${SWARM_SKILL} is missing: the lexicon has nothing to agree with`); return; }
  for (const msg of lexiconFindings(lexicon, repo.read(SWARM_SKILL))) repo.add('error', file, 1, msg);
}
