// Rule 6 of the docs checker: scripts/doc-map.json names every guide, workflow and profile and its target.
import { CONFIG } from './config.mjs';
import { slugify } from './markdown.mjs';

/** Target of a mapping entry: `doctrine:<name>[/<supporting file>][#<section heading>]`, or null. */
export function parseTarget(t) {
  const m = /^doctrine:([a-z0-9]+(?:-[a-z0-9]+)*)(?:\/([^#]+))?(?:#(.+))?$/.exec(String(t ?? ''));
  return m ? { name: m[1], file: m[2] ?? null, section: m[3] ?? null } : null;
}

/** File a done entry's target names. */
function targetFile(e, t) {
  if (e.kind === 'agent') return `${CONFIG.agentsDir}/${t.name}.md`;
  return `skills/${t.name}/${t.file ?? 'SKILL.md'}`;
}

/** A done `reference` is not a stub that only says "Moved to". */
function validateDoneReference(repo, e, src) {
  const moved = /Moved to\b/.test(src);
  // Section stubs inside a reference are fine; a file with nothing but stubs is not a reference.
  const rest = src.split('\n').slice(3).filter((l) => l.trim() && !/^#{1,6}\s/.test(l) && !/Moved to\b/.test(l));
  if (moved && !rest.length) repo.add('error', CONFIG.docMap, 1, `done reference ${e.path} is a stub ("Moved to ..."); map it to its target`);
}

/** Per-kind checks of a done entry whose target file exists. */
function validateDoneKind(repo, e, t, tf, src) {
  const moved = /Moved to\b/.test(src);
  const named = src.includes(`doctrine:${t.name}`);
  if (['stub', 'skill', 'agent'].includes(e.kind) && !(moved && named)) {
    repo.add('error', e.path, 1, `done ${e.kind} entry: this file must be a stub saying "Moved to ... \`doctrine:${t.name}\`"`);
  }
  if (e.kind === 'merge' && !named) repo.add('error', e.path, 1, `done merge entry: this file must name \`doctrine:${t.name}\``);
  if (e.kind === 'split' && repo.fileRole(tf) !== 'shared') repo.add('error', tf, 1, 'split-out file must say `Role: shared`');
  if (e.kind === 'role-line') {
    const s = repo.skills.get(t.name);
    if (!s || s.role !== 'root' || !s.description.startsWith('Root only.')) repo.add('error', e.path, 1, 'done role-line entry: SKILL.md must say `Role: root` and its description must start "Root only."');
  }
}

/** A done entry: its target file and section exist and the source file has the shape its kind requires. */
function validateDone(repo, e) {
  const src = repo.read(e.path);
  if (e.kind === 'reference') { validateDoneReference(repo, e, src); return; }
  const t = parseTarget(e.target);
  if (!t) return;
  const tf = targetFile(e, t);
  if (!repo.has(tf)) { repo.add('error', CONFIG.docMap, 1, `done entry ${e.path}: target file ${tf} does not exist`); return; }
  if (t.section && !repo.anchorsOf(tf).has(slugify(t.section))) repo.add('error', CONFIG.docMap, 1, `done entry ${e.path}: section "${t.section}" not found in ${tf}`);
  validateDoneKind(repo, e, t, tf, src);
}

/** Shape of one entry; adds its path to `seen`. */
function validateEntryShape(repo, e, i, seen) {
  const mf = CONFIG.docMap;
  const where = `entry ${i + 1}${e?.path ? ` (${e.path})` : ''}`;
  if (!e || typeof e.path !== 'string') { repo.add('error', mf, 1, `${where}: \`path\` missing`); return; }
  if (seen.has(e.path)) repo.add('error', mf, 1, `${where}: duplicate path`);
  seen.add(e.path);
  if (!CONFIG.mapKinds.includes(e.kind)) repo.add('error', mf, 1, `${where}: kind "${e.kind}" is not one of ${CONFIG.mapKinds.join(', ')}`);
  if (!CONFIG.mapStatuses.includes(e.status)) repo.add('error', mf, 1, `${where}: status "${e.status}" is not planned or done`);
  if (!repo.has(e.path)) repo.add('error', mf, 1, `${where}: path does not exist`);
  if (e.kind === 'reference' ? e.target != null && e.target !== '' : !parseTarget(e.target)) {
    repo.add('error', mf, 1, `${where}: target "${e.target}" ${e.kind === 'reference' ? 'must be empty for a reference' : 'must be doctrine:<name>[/<file>][#<section>]'}`);
  }
}

/** The doc-map's entries array ([] when the file is missing or unusable); reports parse and shape errors. */
function loadEntries(repo) {
  const mf = CONFIG.docMap;
  let map = null;
  try { map = JSON.parse(repo.read(mf)); } catch (e) { repo.add('error', mf, 1, `invalid JSON: ${e.message}`); }
  if (map && !Array.isArray(map.entries)) { repo.add('error', mf, 1, '`entries` must be an array'); return []; }
  return map ? map.entries : [];
}

/**
 * Rule 6: validate the doc-map.
 * @returns {object[]} the map's entries (empty when there is no usable map)
 */
export function checkDocMap(repo) {
  if (!repo.has(CONFIG.docMap)) return [];
  const entries = loadEntries(repo);
  const seen = new Set();
  for (const [i, e] of entries.entries()) validateEntryShape(repo, e, i, seen);
  for (const f of repo.files) {
    if (CONFIG.mappedDirs.some((d) => f.startsWith(`${d}/`)) && !seen.has(f)) repo.add('error', f, 1, `no ${CONFIG.docMap} entry for this file`);
  }
  for (const e of entries) {
    if (!e || typeof e.path !== 'string' || !repo.has(e.path)) continue;
    if (e.status === 'planned') {
      if (repo.release) repo.add('error', CONFIG.docMap, 1, `planned entry (release mode): ${e.path} (${e.kind}${e.target ? ` -> ${e.target}` : ''})`);
      continue;
    }
    if (e.status === 'done') validateDone(repo, e);
  }
  return entries;
}
