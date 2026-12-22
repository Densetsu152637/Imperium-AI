import { evaluateGitCommand } from './git-rules.mjs';

/** Check without executing the command. Intake markers are checked separately on hosts without a read hook. */
export function shellGuard(event, evaluate = evaluateGitCommand) {
  if (typeof event.command !== 'string' || !event.command.trim()) {
    return { decision: 'deny', reason: 'DOCTRINE-DENY:invalid-command: Expected a nonempty shell command.' };
  }
  const finding = evaluate(event.command, event);
  if (!finding || (finding.level === 'ask' && !event.isLeaf)) return { decision: 'allow' };
  return { decision: 'deny', reason: `DOCTRINE-DENY:${finding.rule}: ${finding.message}` };
}
