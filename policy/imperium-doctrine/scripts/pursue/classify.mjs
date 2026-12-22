// Classification of CI log text against the signature register (skills/pursue/signatures.md). Matching is exact (no
// regex). A log is split into blocks (runs of non-blank lines). Only the matched failure is ever hidden: a whole block
// is replaced only when it holds nothing but that failure; otherwise a logPattern hides just its equal lines and a
// test match hides nothing. A match on an entry that may not hide (expired, unreadable or stale) keeps its text under
// a `re-check:` line. Any doubt leaves the text for the model.
import { hidingState } from './signatures.mjs';

// `gh run view --log-failed` prefixes each line with "<job>\t<step>\t"; Actions logs start lines with a timestamp.
const GH_PREFIX_RE = /^[^\t\r\n]*\t[^\t\r\n]*\t/;
const STAMP_RE = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z ?/;
const WORD = /[A-Za-z0-9_]/;
const PATH_CHAR = /[A-Za-z0-9_.\-\\]/;
/** Words and marks that signal a failure line in common runners; a broad list errs toward showing more. */
const FAILURE_MARK_RE = /\b(?:fail(?:ed|ure|ures|s|ing)?|errors?|panic(?:ked)?|exception|traceback|assert(?:ion)?(?:error)?|fatal|abort(?:ed)?|segfault|timed out|timeout)\b|##\[error\]|[✗✖×]|^not ok\b|^E\s/i;
/** Source locations: path:line, or path(line,col) as tsc and MSBuild print them. */
const LOCATION_RE = /[\w.\\/-]+\.[A-Za-z]\w*(?::(\d+)|\((\d+)(?:,\d+)?\))/g;
/** A block longer than this is never replaced whole. */
export const MAX_WHOLE_BLOCK_LINES = 30;

/** A log line with its `gh` job and step prefix and its timestamp removed, trimmed. */
export const normalizeLine = (line) => line.replace(GH_PREFIX_RE, '').replace(STAMP_RE, '').trim();

/** Split text into lines grouped as blocks (runs of lines that are non-blank once normalised) and separators. */
export function splitBlocks(text) {
  const parts = [];
  for (const raw of String(text).split('\n')) {
    const norm = normalizeLine(raw.replace(/\r$/, ''));
    const kind = norm === '' ? 'sep' : 'block';
    const last = parts[parts.length - 1];
    if (last && last.kind === kind) {
      last.lines.push(raw);
      last.norm.push(norm);
    } else {
      parts.push({ kind, lines: [raw], norm: [norm] });
    }
  }
  return parts;
}

/** True when `needle` occurs in `hay` with no word character on either side. */
function hasWord(hay, needle) {
  for (let i = hay.indexOf(needle); i !== -1; i = hay.indexOf(needle, i + 1)) {
    if (!WORD.test(hay[i - 1] ?? '') && !WORD.test(hay[i + needle.length] ?? '')) return true;
  }
  return false;
}

/** True when `fileLine` (path:line) occurs as a whole path (start, or after a separator) not followed by a digit. */
function hasFileLine(hay, fileLine) {
  for (let i = hay.indexOf(fileLine); i !== -1; i = hay.indexOf(fileLine, i + 1)) {
    const before = hay[i - 1] ?? '';
    const startOk = before === '' || before === '/' || before === '\\' || !PATH_CHAR.test(before);
    if (startOk && !/\d/.test(hay[i + fileLine.length] ?? '')) return true;
  }
  return false;
}

/** Whether one block (its normalised lines) matches an entry exactly. */
export function blockMatches(norm, entry) {
  const m = entry.match;
  if ('logPattern' in m) return norm.some((l) => l === m.logPattern);
  const text = norm.join('\n');
  return hasWord(text, m.test) && hasFileLine(text, m.fileLine);
}

/** Locations in a line, each as path:line. */
const locations = (line) => [...line.matchAll(LOCATION_RE)].map((m) => `${m[0].replace(/[:(].*$/, '')}:${m[1] ?? m[2]}`);

/** A line that belongs to the entry's own failure. */
function ownLine(line, m) {
  if ('logPattern' in m) return line === m.logPattern;
  return hasWord(line, m.test) || hasFileLine(line, m.fileLine);
}

/**
 * Whether a block holds nothing but the entry's failure: short, no other line shows a failure mark, and no line names
 * a location other than the entry's own (for a logPattern, its own line is exempt).
 */
export function blockIsOnly(norm, entry) {
  const m = entry.match;
  if (norm.length > MAX_WHOLE_BLOCK_LINES) return false;
  return norm.every((line) => {
    const own = ownLine(line, m);
    if (!own && FAILURE_MARK_RE.test(line)) return false;
    if ('logPattern' in m) return own || locations(line).length === 0;
    return locations(line).every((loc) => hasFileLine(loc, m.fileLine));
  });
}

const classifiedLine = (e, n) => `classified: ${e.owner.label} (${e.id}; ${n} line(s) hidden)`;

/** One block after a live, hiding entry matched it: replaced whole, only its pattern lines, or unchanged. */
function hideMatched(p, e) {
  if (blockIsOnly(p.norm, e)) return { lines: [classifiedLine(e, p.lines.length)], hidden: p.lines.length };
  if (!('logPattern' in e.match)) return { lines: p.lines, hidden: 0 };
  const lines = p.lines.map((raw, i) => (p.norm[i] === e.match.logPattern ? classifiedLine(e, 1) : raw));
  return { lines, hidden: p.norm.filter((l) => l === e.match.logPattern).length };
}

/**
 * Classify text against register entries at time `now` (ms). Returns { text, classified: [{ id, label, lines }],
 * rechecks: [id] }.
 */
export function classifyText(text, entries, now = Date.now()) {
  const judged = entries.map((e) => ({ e, h: hidingState(e, now) }));
  const hiding = judged.filter((j) => j.h.hide).map((j) => j.e);
  const shown = judged.filter((j) => !j.h.hide);
  const classified = [];
  const rechecks = [];
  const out = splitBlocks(text).flatMap((p) => {
    if (p.kind !== 'block') return p.lines;
    const hit = hiding.find((e) => blockMatches(p.norm, e));
    if (hit) {
      const r = hideMatched(p, hit);
      if (r.hidden) classified.push({ id: hit.id, label: hit.owner.label, lines: r.hidden });
      return r.lines;
    }
    const old = shown.find((j) => blockMatches(p.norm, j.e));
    if (!old) return p.lines;
    rechecks.push(old.e.id);
    return [`re-check: ${old.h.reason} (${old.e.id}); shown in full`, ...p.lines];
  });
  return { text: out.join('\n'), classified, rechecks };
}
