// Work ledger views: board table, next-action ranking and the session-start summary. Pure functions over items.
import { isOpen } from './store.mjs';

export const BOARD_ROWS = 40;
export const NEXT_ROWS = 10;
export const SUMMARY_MAX = 1500;
const RANK = { ci: 0, 'in-review': 1, queued: 2, running: 3 };

const clip = (s, n) => (String(s).length > n ? `${String(s).slice(0, n - 1)}~` : String(s));
const byUpdated = (a, b) => Date.parse(a.updatedAt) - Date.parse(b.updatedAt);

/** Filter items. opts: repo, state, session (for --mine), all (include closed). Returns an array, newest update first. */
export function select(items, opts = {}) {
  return [...items.values()]
    .filter((i) => (opts.all ? true : isOpen(i)))
    .filter((i) => !opts.repo || i.repo === opts.repo)
    .filter((i) => !opts.state || i.state === opts.state)
    .filter((i) => !opts.session || i.session === opts.session)
    .sort((a, b) => byUpdated(b, a));
}

/** A compact table, at most `max` rows plus a count line. */
export function renderBoard(list, max = BOARD_ROWS) {
  if (list.length === 0) return 'no items';
  const rows = list.slice(0, max).map((i) => {
    const block = i.blockers.length ? ` [blocked: ${clip(i.blockers.join('; '), 40)}]` : '';
    return `${clip(i.id, 22)} | ${clip(i.repo, 16)} | ${i.state} | ${i.owner} | ${clip(i.next || i.title, 60)}${block}`;
  });
  const more = list.length > max ? `\n+${list.length - max} more (narrow with --repo or --state)` : '';
  return `id | repo | state | owner | next\n${rows.join('\n')}${more}`;
}

/** Actionable items: open, owner root, no blockers, not in the blocked state. Ranked by state then oldest update. */
export function actionable(items) {
  return [...items.values()]
    .filter((i) => isOpen(i) && i.owner === 'root' && i.blockers.length === 0 && i.state in RANK)
    .sort((a, b) => RANK[a.state] - RANK[b.state] || byUpdated(a, b));
}

/** The session-start summary, at most `max` characters: user-owned items first, then the rest. Empty string when nothing is open. */
export function summarize(items, max = SUMMARY_MAX, cmd = 'node scripts/ledger.mjs board') {
  const open = select(items);
  if (open.length === 0) return '';
  const user = open.filter((i) => i.owner === 'user');
  const rest = open.filter((i) => i.owner !== 'user');
  const lines = [];
  const line = (i) => {
    const block = i.blockers.length ? ` (blocked: ${clip(i.blockers.join('; '), 30)})` : '';
    return `- ${clip(i.id, 24)} [${i.state}, ${i.owner}] ${clip(i.repo, 14)}: ${clip(i.next || i.title, 70)}${block}`;
  };
  const head = `Work ledger: ${open.length} open item(s). Check it before dispatching; keep it current at every milestone.`;
  const tail = (n) => (n > 0 ? `\n+${n} more; run ${cmd}` : '');
  const ordered = [...(user.length ? ['Waiting on the user:'] : []), ...user.map(line), ...(user.length && rest.length ? ['Other open:'] : []), ...rest.map(line)];
  let text = head;
  let shown = 0;
  for (const l of ordered) {
    const countable = l.startsWith('- ');
    const remaining = ordered.slice(ordered.indexOf(l)).filter((x) => x.startsWith('- ')).length;
    if (`${text}\n${l}${tail(countable ? remaining - 1 : remaining)}`.length > max) break;
    text += `\n${l}`;
    if (countable) shown++;
  }
  return text + tail(open.length - shown);
}
