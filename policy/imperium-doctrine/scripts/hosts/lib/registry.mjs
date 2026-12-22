// The host registry: hosts/<id>/host.json files validated by hosts/host.schema.json, plus the lists other tools
// derive from it (entry files, forbidden tokens, heading suffix) and the per-package path filter.
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { validate } from './schema.mjs';

export const DEFAULT_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../../..');

/** Load and validate the schema and every host; returns { hosts, errors }. A broken host is reported, not thrown. */
export function loadRegistry(root = DEFAULT_ROOT) {
  const schema = JSON.parse(readFileSync(join(root, 'hosts/host.schema.json'), 'utf8'));
  const hosts = [];
  const errors = [];
  const dirs = readdirSync(join(root, 'hosts'), { withFileTypes: true }).filter((d) => d.isDirectory()).map((d) => d.name).sort();
  for (const dir of dirs) {
    const file = join(root, 'hosts', dir, 'host.json');
    if (!existsSync(file)) { errors.push(`hosts/${dir}: no host.json`); continue; }
    let host;
    try { host = JSON.parse(readFileSync(file, 'utf8')); } catch (e) { errors.push(`hosts/${dir}/host.json: ${e.message}`); continue; }
    for (const e of validate(host, schema)) errors.push(`hosts/${dir}/host.json ${e}`);
    if (host.id !== dir) errors.push(`hosts/${dir}/host.json: id "${host.id}" does not match its directory`);
    hosts.push(host);
  }
  const ids = hosts.map((h) => h.id);
  for (const id of new Set(ids.filter((x, i) => ids.indexOf(x) !== i))) errors.push(`duplicate host id "${id}"`);
  return { hosts, errors };
}

/** Entry files of every host that has a lane label, as the docs checker lists them (CLAUDE.md for Claude). */
export const hostEntries = (hosts) => hosts.filter((h) => h.laneLabel).map((h) => h.entry.file);

/** Forbidden-in-core tokens contributed by the hosts, in registry order, without duplicates. */
export function hostTokens(hosts) {
  const seen = new Set();
  const out = [];
  for (const t of hosts.flatMap((h) => h.tokens)) {
    const key = `${t.text}|${t.ignoreCase ? 'i' : ''}`;
    if (!seen.has(key)) { seen.add(key); out.push(t); }
  }
  return out;
}

/** The heading-suffix pattern, such as /\((?:Claude) lane\)\s*$/, built from the hosts' lane labels. */
export function sectionSuffix(hosts) {
  const labels = hosts.map((h) => h.laneLabel).filter(Boolean);
  return new RegExp(`\\((?:${labels.join('|')}) lane\\)\\s*$`);
}

/** Whether repo-relative `path` belongs in the package of `host`: the lane filter, `include` and then `exclude` win. */
export function inPackage(host, path, laneOf) {
  const p = path.replace(/\\/g, '/');
  const under = (list) => list.some((e) => p === e || p.startsWith(`${e}/`));
  if (under(host.package.exclude)) return false;
  if (under(host.package.include)) return true;
  const lane = laneOf(p);
  return lane === 'core' || lane === host.lane;
}
