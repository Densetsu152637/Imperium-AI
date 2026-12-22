// Shared readers for the structured tables and checklists in an ecosystem roadmap.
import { err, ok } from './result.mjs';
import { ID_RE, REF_RE, STATUSES, currentRef, currentRepo } from './schema.mjs';
import { normStatus } from './ops.mjs';

/** Split a Markdown section into lines while keeping its original line numbers. */
export function numberedLines(text) {
  return text.replace(/^\uFEFF/, '').split(/\r?\n/).map((text, index) => ({ text, line: index + 1 }));
}

/** Return blocks that start at headings matching a regex at the requested depth. */
export function blocks(lines, heading) {
  const out = [];
  for (const entry of lines) {
    const match = heading.exec(entry.text);
    if (match) out.push({ match, line: entry.line, lines: [] });
    else out.at(-1)?.lines.push(entry);
  }
  return out;
}

/** Parse the rows of the only Markdown table in the region, checking its expected heading and width. */
export function tableRows(lines, headings) {
  const table = lines.filter(({ text }) => text.startsWith('|'));
  const cells = (row) => row.text.trim().slice(1, -1).split(/(?<!\\)\|/).map((value) => value.trim().replace(/\\\|/g, '|'));
  if (!table[0] || cells(table[0]).join('\0') !== headings.join('\0') || !/^\|(?:\s*:?-+:?\s*\|)+\s*$/.test(table[1]?.text ?? '')) {
    return err('expected a table with columns ' + headings.join(', '));
  }
  const rows = table.slice(2).map((row) => ({ line: row.line, cells: cells(row) }));
  const invalid = rows.find((row, index) => row.cells.length !== headings.length || !table[index + 2].text.trimEnd().endsWith('|'));
  return invalid ? err('invalid table row at line ' + invalid.line) : ok(rows);
}

const DEFAULT_REPOS = {
  ai: 'Imperium-App', cloud: 'Imperium-Cloud', doctrine: 'Imperium-Doctrine', hwlock: 'Hardware-Lock',
  models: 'Imperium-Models', nursery: 'Imperium-Nursery', ratio: 'Ratio', research: 'Imperium-Research',
};

const bare = (text) => text.replace(/\x60/g, '').trim();
/** A GitHub URL, qualified ref, or the roadmap's repository short form. */
export function githubRef(text) {
  const value = bare(text);
  const route = /github\.com\/([^/\s]+\/[^/\s]+)\/(?:pull|issues)\/([1-9]\d*)/.exec(value);
  if (route) return currentRef(route[1] + '#' + route[2]);
  if (REF_RE.test(value)) return currentRef(value);
  const short = /^([A-Za-z-]+)#([1-9]\d*)$/.exec(value);
  if (!short) return null;
  const repo = DEFAULT_REPOS[short[1].toLowerCase()] ?? Object.values(DEFAULT_REPOS).find((x) => x.toLowerCase() === currentRepo(short[1]).toLowerCase());
  return repo ? 'Densetsu152637/' + repo + '#' + short[2] : null;
}

/** Resolve every comma-separated PR and reject unknown repository abbreviations. */
export function pullRequests(text) {
  if (/^(?:—|none)?$/.test(text)) return ok([]);
  const parts = text.split(/,\s*/);
  const refs = parts.map(githubRef);
  const invalid = refs.indexOf(null);
  return invalid < 0 ? ok(refs) : err('unrecognised PR reference ' + parts[invalid]);
}

/** Separate the base status and exact parenthesised qualifier used in the original table. */
export function rowStatus(text) {
  const match = /^([^()]+?)(?:\s+\((.+)\))?$/.exec(text);
  const status = match && normStatus(match[1]);
  return STATUSES.includes(status) ? ok({ status, qualifier: match[2] ?? '' }) : err('unknown status ' + text);
}

/** Read IDs from a list; a final full stop in prose belongs to the sentence, not the ID. */
export function proseIds(text) {
  return text.trim().replace(/\.$/, '').split(/,\s*/);
}

/** Preserve checkbox state, original component ID and unbroken Markdown from each checklist item. */
export function bodyContent(lines, id) {
  const acceptance = [];
  const notes = [];
  let current = null;
  for (const { text, line } of lines) {
    const marker = /^(\s*)[-*] \[([ xX])\]\s+(?:\(([^)]+)\)\s+)?(.+)$/.exec(text);
    if (marker) {
      const origin = marker[3] ?? id;
      if (!ID_RE.test(origin)) return err('invalid checklist origin ' + origin + ' at line ' + line);
      acceptance.push({ text: marker[4], done: marker[2] !== ' ', origin });
      current = { indent: marker[1].length, item: acceptance.at(-1) };
    } else if (current && /^ +\S/.test(text) && text.search(/\S/) > current.indent) {
      current.item.text += '\n' + text.trim();
    } else {
      current = null;
      if (/^\s*[-*] \[/.test(text)) return err('invalid checklist marker at line ' + line);
      if (text !== '- Checklist:') notes.push(text);
    }
  }
  return ok({ notes: notes.join('\n').trim(), acceptance });
}
