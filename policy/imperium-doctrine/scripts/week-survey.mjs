#!/usr/bin/env node
// End-of-week survey: read-only facts for root's cleanup (skills/dispatch/usage.md#end-of-week-cleanup). Deletes,
// pushes and stops nothing; no agents, no network (the retire sweep runs offline and dry-run).
//   node scripts/week-survey.mjs --repo <checkout> [--repo ...] [options]
// Options:
//   --repo <dir>            a checkout to survey (repeatable; at least one): unpushed and ahead-of-integration branches,
//                           the retire.mjs sweep report and the worktrees with their sizes
//   --remote <name>         remote for pushed-ness and the integration ref (default origin)
//   --process-record <file> JSON of processes root started, { "processes": [{ "pid": 123, "purpose": "..." }] } (or a
//                           bare array); reports whether each pid exists, stops none
//   --memory-index <file>   the persistent memory index (MEMORY.md); reports its entry count and whether pruning is due
//   --drive <path>          a path whose volume's free space to report (repeatable; default: each --repo's volume)
//   --max <n>               list at most n items per list (default 50, at most 500)
// Output: one JSON document on stdout. Exit 0 when every section succeeded; 1 when a section reported an error
// (the JSON is still printed); 2 on a usage error (message on stdout after "error:").
import { isMain } from './hooks/lib/hook-io.mjs';
import { parseOptions, survey } from './week-survey/survey.mjs';

export const USAGE = [
  'usage: node scripts/week-survey.mjs --repo <checkout> [--repo ...] [--remote origin] [--process-record <file>]',
  '       [--memory-index <file>] [--drive <path> ...] [--max 50]',
  'Read-only; prints JSON. See the header of scripts/week-survey.mjs.',
].join('\n');

/** Run the CLI; returns { code, out }. Never throws. */
export function main(argv, deps = {}) {
  const parsed = parseOptions(argv);
  if (!parsed.ok) return { code: 2, out: `error: ${parsed.error}\n${USAGE}` };
  if (parsed.value.help) return { code: 0, out: USAGE };
  const { failed, report } = survey(parsed.value, deps);
  return { code: failed ? 1 : 0, out: JSON.stringify(report, null, 2) };
}

if (isMain(import.meta.url)) {
  const r = main(process.argv.slice(2));
  process.stdout.write(`${r.out}\n`);
  process.exitCode = r.code;
}
