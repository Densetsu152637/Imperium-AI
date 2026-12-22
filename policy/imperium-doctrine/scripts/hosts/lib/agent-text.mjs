// Helpers shared by the adapters that turn an agent profile into a host's own agent file (DCT-XHOST XH6, XH7).
import { rewriteLinks } from './links.mjs';

export const TIER_NAMES = ['economy', 'specialist', 'frontier'];
const ROOT_VAR = '${CLAUDE_PLUGIN_ROOT}/';

/**
 * The body of an agent file, after its frontmatter. With `link` ({ from, to, known }: the source path, the output path and the
 * set of packaged paths) every link is rewritten relative to the output location and a link to an absent file becomes plain
 * text, so no generated agent file holds a link that points nowhere. Without it, plugin-root links become package-root paths.
 */
export function agentBody(text, link = null) {
  const lines = text.replace(/\r\n/g, '\n').split('\n');
  const end = lines[0] === '---' ? lines.indexOf('---', 1) : -1;
  let body = lines.slice(end + 1).join('\n');
  if (link) body = rewriteLinks(body, link.from, link.known, { to: link.to }).text;
  return body.split(ROOT_VAR).join('').trim();
}
