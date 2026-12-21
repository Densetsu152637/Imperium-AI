#!/usr/bin/env node
// Publish check (check mode only): verify a branch before root pushes it or opens or readies its PR. Reads only.
//   node scripts/publish-check.mjs --repo <path> --branch <name> --reviewed-head <sha> --result <file>
//        [--claimed-path <path> ...] [--pointer "<RESULT line>"] [--pr-body <file>] [--remote <name>]
// Prints a JSON report ({ clean, head, reviewedHeadMatches, aheadOfReviewed, pathsClaimedNotInCommit,
// pathsInCommitNotClaimed, pointerMatchesFile, prBodyFields, pushRef, ready }). Exit 0 when ready, 1 when not,
// 2 on a usage or git error. It never pushes; the push, `gh pr create` and `gh pr ready` stay with root.
import { parseArgs } from 'node:util';
import { isMain } from './hooks/lib/hook-io.mjs';
import { runCheck } from './publish-check/check.mjs';

const OPTIONS = {
  repo: { type: 'string' }, branch: { type: 'string' }, 'reviewed-head': { type: 'string' }, result: { type: 'string' },
  'claimed-path': { type: 'string', multiple: true }, pointer: { type: 'string' }, 'pr-body': { type: 'string' },
  remote: { type: 'string' }, help: { type: 'boolean' },
};
const USAGE = 'usage: node scripts/publish-check.mjs --repo <path> --branch <name> --reviewed-head <sha> --result <file> [--claimed-path <p> ...] [--pointer <line>] [--pr-body <file>] [--remote <name>]';

/** Parse argv into runCheck options: Result of the options. */
export function parse(argv) {
  let v;
  try {
    v = parseArgs({ args: argv, options: OPTIONS, allowPositionals: false }).values;
  } catch (e) {
    return { ok: false, error: e.message };
  }
  if (v.help) return { ok: true, help: true };
  return {
    ok: true,
    value: { repo: v.repo, branch: v.branch, reviewedHead: v['reviewed-head'], claimedResult: v.result, claimedPaths: v['claimed-path'] ?? [], pointer: v.pointer, prBody: v['pr-body'], remote: v.remote },
  };
}

/** CLI entry: returns the exit code and prints the report. */
export function main(argv, out = console) {
  const a = parse(argv);
  if (a.ok && a.help) { out.log(USAGE); return 0; }
  if (!a.ok) { out.error(a.error.startsWith('usage') ? a.error : `error: ${a.error}\n${USAGE}`); return 2; }
  const r = runCheck(a.value);
  if (!r.ok) { out.error(`error: ${r.error}`); return 2; }
  out.log(JSON.stringify(r.value, null, 2));
  return r.value.ready ? 0 : 1;
}

if (isMain(import.meta.url)) process.exit(main(process.argv.slice(2)));
