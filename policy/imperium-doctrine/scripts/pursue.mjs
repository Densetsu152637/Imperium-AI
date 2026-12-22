#!/usr/bin/env node
// Pursued goals CLI (skills/pursue, mechanics in hooks/pursue.md). Exit 0: done or success; 1: not done, refused or
// partly unknown; 2: usage or input error.
//   pursue goal init --id <id> --text "<text>" [--file <path>]
//   pursue goal check|status|close (<id> | --file <path>) [--cwd <dir>]
//   pursue sig add --id <id> --repo <owner/name> --pr <n> [--label "<text>"] (--test <name> --file-line <path:line> | --log-pattern "<line>")
//   pursue sig match [--file <log>]      (stdin when no --file)
//   pursue sig expire [--states <json>]  (PR states through gh, or a {"<repo>#<pr>": "MERGED"} file)
//   pursue sig list
//   pursue question add --id <id> --text "<text>" [--blocks <node,node>] | checkin [--blocked <id,id>] | list
//   pursue answer <id> "<verbatim text>"   (or --text <text>): appends the owner's answer to the ledger with today's date
//   pursue ledger list [--brief <topic>]
//   pursue ledger seed --file <absolute>  imports a private historical batch
//   For foreground snapshots, see node scripts/pursue-checkin.mjs --help.
import { parseArgs } from 'node:util';
import { isMain } from './hooks/lib/hook-io.mjs';
import { goalCommand } from './pursue/cli-goal.mjs';
import { tryCatch } from './pursue/result.mjs';
import { sigCommand } from './pursue/cli-sig.mjs';
import { answerCommand, ledgerCommand, questionCommand } from './pursue/cli-ledger.mjs';

const OPTIONS = {
  id: { type: 'string' }, text: { type: 'string' }, file: { type: 'string' }, cwd: { type: 'string' },
  repo: { type: 'string' }, pr: { type: 'string' }, label: { type: 'string' }, test: { type: 'string' },
  'file-line': { type: 'string' }, 'log-pattern': { type: 'string' }, states: { type: 'string' },
  blocks: { type: 'string' }, blocked: { type: 'string' }, brief: { type: 'string' },
};

/** Run the CLI on argv; resolves { code, out }. */
export async function main(argv, env = process.env) {
  const parsed = tryCatch(() => parseArgs({ args: argv, options: OPTIONS, allowPositionals: true, strict: true, tokens: true }));
  if (!parsed.ok) return { code: 2, out: 'error: invalid arguments' };
  switch (parsed.value.positionals[0]) {
    case 'goal': return goalCommand(parsed.value, env);
    case 'sig': return sigCommand(parsed.value, env);
    case 'question': return questionCommand(parsed.value, env);
    case 'answer': return answerCommand(parsed.value, env);
    case 'ledger': return ledgerCommand(parsed.value, env);
    default: return { code: 2, out: 'usage: pursue goal|sig|question|answer|ledger <subcommand> (check-in snapshots: node scripts/pursue-checkin.mjs --help)' };
  }
}

if (isMain(import.meta.url)) {
  const r = await main(process.argv.slice(2));
  process.stdout.write(`${r.out}\n`);
  process.exitCode = r.code;
}
