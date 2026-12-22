// Session-start ledger part: a capped summary of the persistent work ledger, or null when nothing is open.
// Fails open: any error gives null.
import path from 'node:path';
import { dataDir, pluginRoot } from './hook-io.mjs';
import { loadBoard } from '../../ledger/store.mjs';
import { SUMMARY_MAX, summarize } from '../../ledger/view.mjs';

/** { full, pointer } for the ledger part, or null. The summary never exceeds SUMMARY_MAX characters. */
export function buildLedgerPart(env = process.env) {
  try {
    const script = path.join(pluginRoot(env), 'scripts', 'ledger.mjs').replaceAll('\\', '/');
    const board = loadBoard(path.join(dataDir(env), 'ledger'));
    if (!board.ok) return null;
    const full = summarize(board.value, SUMMARY_MAX, `node ${script} board`);
    if (!full) return null;
    return { full, pointer: `Work ledger has open items: run node ${script} board before dispatching.` };
  } catch {
    return null;
  }
}
