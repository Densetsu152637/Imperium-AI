// Versioned schema of a plan directory: plan.json (the plan document) and nodes/<id-slug>.json (one file per node).
// Validators return a list of messages; an empty list means valid. Unknown fields are refused so a typo is caught.
import { uniqSorted } from './result.mjs';

export const SCHEMA_VERSION = 1;
export const STATUSES = ['pending', 'in progress', 'in review', 'blocked', 'done', 'owner-deferred'];
export const KINDS = ['pr', 'decision', 'input', 'review', 'task', 'unrefined'];
export const SIZES = ['minor-set', 'few-medium', 'large'];
export const ID_RE = /^[A-Za-z0-9][A-Za-z0-9._/-]{0,59}$/;
export const GROUP_RE = /^[A-Za-z0-9][A-Za-z0-9 ._/-]{0,59}$/;
/** A pull request or issue reference: owner/repo#N. */
export const REF_RE = /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+#[1-9][0-9]*$/;

const NODE_KEYS = ['id', 'title', 'group', 'kind', 'status', 'size', 'security', 'securityReason', 'blockedReason', 'repos', 'paths', 'depends', 'acceptance', 'aliases', 'issues', 'prs', 'notes'];
const SET_KEYS = ['repos', 'paths', 'depends', 'aliases', 'issues', 'prs'];
const isStr = (v) => typeof v === 'string';
const strList = (v) => Array.isArray(v) && v.every(isStr);
const isObj = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);

/** A node with every field present; `fields` overrides the defaults. */
export function newNode(fields) {
  return {
    id: '', title: '', group: 'default', kind: 'pr', status: 'pending', size: null,
    security: false, securityReason: '', blockedReason: '',
    repos: [], paths: [], depends: [], acceptance: [], aliases: [], issues: [], prs: [], notes: '',
    ...fields,
  };
}

/** Messages for everything wrong with one node object. */
export function validateNode(n) {
  if (!isObj(n)) return ['node must be an object'];
  const m = [];
  for (const k of Object.keys(n)) if (!NODE_KEYS.includes(k)) m.push(`unknown field ${k}`);
  for (const k of NODE_KEYS) if (!(k in n)) m.push(`missing field ${k}`);
  if (m.length) return m;
  if (!isStr(n.id) || !ID_RE.test(n.id)) m.push('id must be 1 to 60 characters: letters, digits, . _ / - (starting with a letter or digit)');
  if (!isStr(n.title) || !n.title.trim()) m.push('title must be a non-empty string');
  if (!isStr(n.group) || !GROUP_RE.test(n.group)) m.push('group must be 1 to 60 characters: letters, digits, spaces, . _ / -');
  if (!KINDS.includes(n.kind)) m.push(`kind must be one of ${KINDS.join(', ')}`);
  if (!STATUSES.includes(n.status)) m.push(`status must be one of ${STATUSES.join(', ')}`);
  if (n.size !== null && !SIZES.includes(n.size)) m.push(`size must be null or one of ${SIZES.join(', ')}`);
  if (typeof n.security !== 'boolean') m.push('security must be true or false');
  if (!isStr(n.securityReason)) m.push('securityReason must be a string');
  else if (n.security === true && !n.securityReason.trim()) m.push('a security node needs a securityReason');
  if (!isStr(n.blockedReason)) m.push('blockedReason must be a string');
  for (const k of ['repos', 'paths']) if (!strList(n[k])) m.push(`${k} must be a list of strings`);
  for (const k of ['depends', 'aliases']) if (!strList(n[k]) || !n[k].every((x) => ID_RE.test(x))) m.push(`${k} must be a list of valid IDs`);
  for (const k of ['issues', 'prs']) if (!strList(n[k]) || !n[k].every((x) => REF_RE.test(x))) m.push(`${k} must be a list of owner/repo#N references`);
  if (!Array.isArray(n.acceptance)) m.push('acceptance must be a list');
  else {
    n.acceptance.forEach((a, i) => {
      if (!isObj(a) || !isStr(a.text) || !a.text.trim() || typeof a.done !== 'boolean' || !isStr(a.origin) || !ID_RE.test(a.origin)) {
        m.push(`acceptance item ${i + 1} must be { text, done, origin } with a non-empty text and a valid origin ID`);
      }
    });
  }
  if (!isStr(n.notes)) m.push('notes must be a string');
  if (n.depends?.includes?.(n.id)) m.push('a node cannot depend on itself');
  return m;
}

/** Messages for everything wrong with the plan document. */
export function validatePlanDoc(p) {
  if (!isObj(p)) return ['plan.json must be an object'];
  const m = [];
  if (typeof p.schema !== 'number') m.push('schema must be a number');
  else if (p.schema > SCHEMA_VERSION) m.push(`schema ${p.schema} is newer than this tool understands (${SCHEMA_VERSION}); update Doctrine`);
  else if (p.schema !== SCHEMA_VERSION) m.push(`schema ${p.schema} is not supported (expected ${SCHEMA_VERSION})`);
  if (!isStr(p.title) || !p.title.trim()) m.push('title must be a non-empty string');
  const list = (key, each) => {
    if (!Array.isArray(p[key])) { m.push(`${key} must be a list`); return; }
    const seen = new Set();
    p[key].forEach((x, i) => {
      if (!isObj(x)) { m.push(`${key}[${i}] must be an object`); return; }
      each(x, `${key}[${i}]`);
      if (isStr(x.id)) { if (seen.has(x.id)) m.push(`${key}[${i}]: duplicate id ${x.id}`); seen.add(x.id); }
    });
  };
  list('groups', (g, at) => {
    if (!isStr(g.id) || !GROUP_RE.test(g.id)) m.push(`${at}: invalid id`);
    if (!isStr(g.title)) m.push(`${at}: title must be a string`);
  });
  list('gates', (g, at) => {
    if (!isStr(g.id) || !ID_RE.test(g.id)) m.push(`${at}: invalid id`);
    if (!isStr(g.title)) m.push(`${at}: title must be a string`);
    if (typeof g.open !== 'boolean') m.push(`${at}: open must be true or false`);
    if (!strList(g.groups) || !strList(g.nodes)) m.push(`${at}: groups and nodes must be lists of strings`);
  });
  list('revisions', (r, at) => {
    if (!Number.isInteger(r.rev) || !isStr(r.date) || !isStr(r.op) || !isStr(r.note)) m.push(`${at}: needs rev (integer), date, op and note`);
  });
  list('moves', (v, at) => {
    if (!isStr(v.id) || !isStr(v.ref) || !isStr(v.title)) m.push(`${at}: needs id, title and ref`);
  });
  return m;
}

/** A node with its set-like lists sorted and de-duplicated (acceptance keeps its order). */
export function normalizeNode(n) {
  const out = { ...n };
  for (const k of SET_KEYS) out[k] = uniqSorted(n[k]);
  return out;
}
