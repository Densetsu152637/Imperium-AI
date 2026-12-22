// Findings the git guard returns: a level ('deny' blocks, 'ask' prompts), the rule id and the message shown.

/** A blocking finding. */
export const D = (rule, message) => ({ level: 'deny', rule, message });
/** A finding that asks the user. */
export const A = (rule, message) => ({ level: 'ask', rule, message });

/** Ask finding for a command that publishes a release; `what` names the command. */
export const publishAsk = (what) => A('publish', `${what} publishes a release, which cannot be undone. Only root publishes, with the user's authorization (skill doctrine:operations, release); report the prepared release instead.`);
/** Ask finding for a command that changes real infrastructure; `what` names the command. */
export const infraAsk = (what) => A('infra-apply', `${what} changes real infrastructure; the guard cannot tell a local target from a shared one. Only root applies, with the user's authorization (skill doctrine:operations, infrastructure); report the plan or diff instead.`);

/** Deny finding for a command the guard cannot analyse within its limits (it fails closed): `what` names the limit hit. */
export const limitDeny = (what) => D('analysis-limit', `git-guard could not analyse this command safely: ${what}. It is denied rather than allowed unanalysed; split it into simple commands.`);
