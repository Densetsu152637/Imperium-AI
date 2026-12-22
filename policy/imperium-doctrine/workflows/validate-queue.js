export const meta = {
  name: 'validate-queue',
  description: 'Doctrine validation queue: one lease holder runs a batch of branch checks one after another under one hardware_lock lease sized from cores, returns unverified and relyOnCi when the lease is refused past the wait limit; never pushes or merges',
  whenToUse: 'Several branches need builds or tests on shared hardware: queue them behind one lease instead of one lease per leaf, with CI as the fallback.',
  phases: [
    { title: 'Lease', detail: 'one holder takes one lease, runs every command in order in a throwaway worktree per branch, releases and cleans up' },
    { title: 'Read', detail: 'tier 3 only: an Economy reader digests the log of each failing branch' },
  ],
}

// doctrine:tiers:begin
const TIERS = (typeof tiers !== 'undefined' && tiers) || {"economy":"haiku","specialist":"sonnet","frontier":"opus"}
// doctrine:tiers:end

/*
 * Imperium Doctrine built-in workflow: validate-queue. class: procedure. nesting: none (no child workflows; tier 1 is
 * one agent). It never pushes, merges, commits, writes memory or edits files in a branch under test. Code computes the
 * lease amounts, the statuses and the cleanup result; the holder only runs commands and reports each exit code.
 *
 * args (object):
 *   branches      [{ repo, ref, commands, os?, label }]   repo = absolute checkout path, ref = branch, tag or commit,
 *                                                         commands = shell strings run in order inside a worktree of ref,
 *                                                         os = the OS the commands need (a host that differs skips the branch),
 *                                                         label = unique name for the branch in the result
 *   leaseWaitMin  number     optional minutes to wait for the lease (default 10, 1-120)
 *   cores         number     optional cores the commands need (default 2, 1-64); the lease asks for this, never the host's core count
 *   onTimeout     string     optional 'unverified' (default) or 'retry-once' (one notified retry within leaseWaitMin)
 *   cleanup       boolean    optional remove each created worktree after its commands (default true)
 *   worktreeRoot  string     optional folder for the throwaway worktrees (default: the owner's worktree root, one folder per repo, `validate-<label>`)
 *   ceiling       string     optional highest model any stage may use (economy, specialist or frontier; default none)
 *   tier          number     optional intensity 1-3 (default 2): tier 1 runs the first branch only (1 agent, verified false);
 *                            tier 2 is one holder for the whole batch; tier 3 adds one Economy reader per failing branch
 *
 * returns {
 *   results: [{ label, commands: [{ cmd, exit, pass }], status: 'pass' | 'fail' | 'unverified', holder?, skipped?, digest? }],
 *   relyOnCi: boolean (true when any result is unverified or cleanup is unknown),
 *   worktreesLeft: [path | '<unknown:label>'] (worktrees left behind or branches whose state was never reported),
 *   lease: { cpu, ram, resources, waitMin },
 *   verified: boolean (false when tier 1 left branches out or any result is unverified),
 *   remaining: [label] (branches not run),
 *   pushed: false,
 * }
 */

const a = args || {}
const TIER = a.tier || 2
const clamp = (n, lo, hi, d) => (Number.isFinite(n) ? Math.min(hi, Math.max(lo, Math.floor(n))) : d)
const CORES = clamp(a.cores, 1, 64, 2)
const WAIT = clamp(a.leaseWaitMin, 1, 120, 10)
const RETRY = a.onTimeout === 'retry-once'
const CLEANUP = a.cleanup !== false
const MODEL = TIERS.economy

const all = (a.branches || []).filter((b) => b && b.repo && b.ref && b.label && Array.isArray(b.commands))
const queue = TIER <= 1 ? all.slice(0, 1) : all
const remaining = all.filter((b) => !queue.includes(b)).map((b) => b.label)
// Lease sized to the commands: cores asked for, RAM at 2 GiB a core, plus the default disk share. Never the host's core count.
const lease = { cpu: CORES, ram: CORES * 2048, resources: ['cpu', 'ram', 'disk'], waitMin: WAIT }

const RULES = 'Never push, merge, tag, publish, commit or edit tracked files in a branch under test. Never use /hwlock break and never message other sessions. Do not weaken or skip a command to get a pass. End the separate leaf report with a valid doctrine-result/1 fenced JSON block. Return only the supplied stage schema in the structured response.'

const RUN = {
  type: 'object',
  properties: {
    leaseGranted: { type: 'boolean' },
    holder: { type: 'string' },
    branches: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          label: { type: 'string' },
          worktree: { type: 'string' },
          removed: { type: 'boolean' },
          skipped: { type: 'string' },
          commands: { type: 'array', items: { type: 'object', properties: { cmd: { type: 'string' }, exit: { type: 'number' }, tail: { type: 'string' } }, required: ['cmd', 'exit'] } },
        },
        required: ['label', 'commands'],
      },
    },
  },
  required: ['leaseGranted', 'branches'],
}
const DIGEST = { type: 'object', properties: { digest: { type: 'string' } }, required: ['digest'] }

const unverified = (b, why, holder) => ({ label: b.label, commands: [], status: 'unverified', ...(holder ? { holder } : {}), skipped: why })

if (!queue.length) {
  log('no valid branches (each needs repo, ref, label and a commands array): nothing to run')
  return { results: [], relyOnCi: false, worktreesLeft: [], lease, verified: false, remaining: [], pushed: false }
}

log(`${queue.length} branch(es) -> 1 holder, lease cpu ${lease.cpu}, ram ${lease.ram} MiB, wait ${WAIT} min (tier ${TIER})${remaining.length ? `; ${remaining.length} left out at tier 1` : ''}`)
phase('Lease')
const plan = queue.map((b) => `- label ${b.label}: repo ${b.repo}, ref ${b.ref}${b.os ? `, needs OS ${b.os}` : ''}\n${b.commands.map((c, i) => `    ${i + 1}. ${c}`).join('\n')}`).join('\n')
const run = await agent(
  `You are the one lease holder for this validation batch. Steps, in order:
1. Call hardware_lock with action "acquire", resources ${JSON.stringify(lease.resources)}, amounts {"cpu": ${lease.cpu}, "ram": ${lease.ram}} (disk takes its default share), expectedMinutes ${WAIT * 3}, reason "validate-queue batch". Do not ask for more than these amounts. If refused or queued, stay in the queue and do other ready work for at most ${WAIT} minute(s) total. Never poll. ${RETRY ? 'Retry acquire once only when hardware_lock explicitly tells you to retry before that deadline. Never restart the wait timer.' : 'Do not retry acquire.'} If no grant arrives by the deadline, run nothing, set leaseGranted false and put the holder named in the denial in holder.
2. Once granted, handle each branch below one after another, never in parallel. For each: if it names an OS that differs from this host's, run nothing for it and put the reason in skipped. Otherwise create a detached worktree of its repo at its ref${a.worktreeRoot ? ` under ${a.worktreeRoot}` : ' in the owner worktree location'} (folder name validate-<label>), run its commands in order inside that worktree, and record every command's exact cmd text as given and exact exit code; for a command that exits non-zero also put the last 40 lines of its output in tail, captured before any worktree is removed. Keep going after a failing command only when a later command is independent; otherwise stop that branch and leave its remaining commands out.
3. ${CLEANUP ? 'After each branch remove its worktree (git worktree remove -f, then prune) and set removed to whether that worked.' : 'Leave the worktrees in place and set removed false.'} Report each worktree path.
4. Release the lease with hardware_lock action "release" before you return, also after a failure. Do not hold any other lease.
${RULES}
Branches:
${plan}`,
  { label: 'holder', phase: 'Lease', schema: RUN, agentType: 'doctrine:validator', model: MODEL, effort: 'low' }
)

let results
let worktreesLeft = []
if (!run) {
  results = queue.map((b) => unverified(b, 'the lease holder failed to report'))
  // The holder may still hold the lease and have left worktrees: unknown, not absent.
  worktreesLeft = queue.map((b) => `<unknown:${b.label}>`)
} else if (!run.leaseGranted) {
  // B1: nothing ran. The whole batch is unverified and CI is the check of record.
  results = queue.map((b) => unverified(b, `lease refused past ${WAIT} min`, run.holder))
} else {
  const byLabel = new Map((run.branches || []).map((r) => [r.label, r]))
  results = queue.map((b) => {
    const r = byLabel.get(b.label)
    if (!r) { worktreesLeft.push(`<unknown:${b.label}>`); return unverified(b, 'the holder reported nothing for this branch', run.holder) }
    if (r.skipped) return unverified(b, r.skipped, run.holder)
    const commands = (r.commands || []).map((c) => ({ cmd: c.cmd, exit: c.exit, pass: c.exit === 0, ...(c.tail ? { tail: c.tail } : {}) }))
    // A branch passes only when exactly the assigned commands ran, in order, and every one exited 0.
    const complete = commands.length === b.commands.length && b.commands.every((cmd, i) => commands[i].cmd === cmd && commands[i].pass)
    const failed = commands.some((c) => !c.pass)
    return { label: b.label, commands, status: failed ? 'fail' : complete ? 'pass' : 'unverified', holder: run.holder }
  })
  worktreesLeft.push(...(run.branches || []).filter((r) => r.worktree && r.removed !== true).map((r) => r.worktree))
}

if (TIER >= 3) {
  phase('Read')
  const bad = results.filter((r) => r.status === 'fail')
  const digests = await parallel(bad.map((r) => () => agent(
    `Read-only. Branch "${r.label}" failed these commands (exit code and output tail each): ${JSON.stringify(r.commands.filter((c) => !c.pass))}. The output tail of each failing command is included above; give a three-line digest: the decisive error line, the likely cause and the file. Run nothing. ${RULES}`,
    { label: `read:${r.label}`, phase: 'Read', schema: DIGEST, agentType: 'doctrine:explorer', model: MODEL, effort: 'low' }
  )))
  bad.forEach((r, i) => { if (digests[i]) r.digest = digests[i].digest })
}

const anyUnverified = results.some((r) => r.status === 'unverified')
return { results, relyOnCi: anyUnverified || worktreesLeft.some((w) => w.startsWith('<unknown:')), worktreesLeft, lease, verified: !anyUnverified && !remaining.length, remaining, pushed: false }
