// Trace harness CLI for the built-in workflows (orchestrations/<name>/). It runs each library script in Node against
// its fixture for every tier its contract lists, then checks the contract, the fixture, the invariants and the
// golden trace.
//   node scripts/workflow-trace.mjs                 check every orchestration (CI runs this; exit 1 on any problem)
//   node scripts/workflow-trace.mjs <name> ...      check the named orchestrations
//   node scripts/workflow-trace.mjs --write <name>  regenerate trace.golden.json (review the diff before committing)
// Exit codes: 0 all good, 1 a problem was found, 2 usage error.
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkOrchestration, listOrchestrations } from './orchestrations/contracts.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const args = process.argv.slice(2);
const write = args.includes('--write');
const names = args.filter((a) => !a.startsWith('--'));
const unknown = args.filter((a) => a.startsWith('--') && a !== '--write');
if (unknown.length) {
  process.stderr.write(`unknown option ${unknown.join(' ')}\n`);
  process.exit(2);
}
const all = listOrchestrations(root);
const selected = names.length ? names : all;
const missing = selected.filter((n) => !all.includes(n));
if (missing.length) {
  process.stderr.write(`no orchestration named ${missing.join(', ')} (have: ${all.join(', ') || 'none'})\n`);
  process.exit(2);
}
if (write && names.length === 0) {
  process.stderr.write('--write needs the orchestration names, so that every golden is regenerated on purpose\n');
  process.exit(2);
}

let failed = 0;
for (const name of selected) {
  const result = await checkOrchestration(root, name, { write });
  if (result.problems.length) {
    failed++;
    process.stdout.write(`FAIL ${name}\n`);
    for (const problem of result.problems) process.stdout.write(`  - ${problem}\n`);
  } else {
    process.stdout.write(`${write ? 'wrote' : 'ok'} ${name}\n`);
  }
}
process.stdout.write(`${selected.length - failed} of ${selected.length} orchestration(s) ${write ? 'written' : 'pass'}\n`);
process.exitCode = failed ? 1 : 0;
