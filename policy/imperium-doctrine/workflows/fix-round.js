export const meta = {
  name: 'fix-round',
  description: 'Doctrine CI fix round: classify a failing check as flake, infra or real, route a real failure or a merge conflict to one implementer, gate the fix diff with a critic until converged; returns the reviewed commit, never pushes, merges or reruns',
  whenToUse: 'A required check failed on a PR head, or a PR has a merge conflict: get a reviewed fix commit (or a rerun recommendation for a flake) for root to push.',
  phases: [
    { title: 'Classify', detail: 'a debugger reads the failing log and classifies it flake, infra, real or unknown; only real goes on' },
    { title: 'Fix', detail: 'one implementer fixes the cause (ci) or merges the base and resolves the conflict, in the PR worktree' },
    { title: 'Review', detail: 'a critic gates the fix diff only with the CI fix round checklist; loop Fix and Review until converged or maxRounds' },
  ],
}

// doctrine:tiers:begin
const TIERS = (typeof tiers !== 'undefined' && tiers) || {"economy":"haiku","specialist":"sonnet","frontier":"opus"}
// doctrine:tiers:end

/*
 * Imperium Doctrine built-in workflow: fix-round. It commits in the PR's worktree only: it never pushes, reruns CI, merges, writes the flake register,
 * Class: procedure. Nesting: none (no child workflows).
 * comments or edits the PR. Swarm size: one debugger (ci only), then 1 implementer and 1 critic per round; tier 1 caps
 * the whole run at 3 agents (one round). At tier 2 and above a flake or infra call is also checked by a refuting critic.
 * Root keeps the push, the rerun, the register, the roughly 10-line self-fix and the merge.
 *
 * args (object):
 *   repo            string     absolute path of the main checkout
 *   repoKey         string     optional stable owner/repository identifier for writer-cap enforcement
 *   worktree        string     optional absolute path of the PR's worktree (else a fresh one is made for `branch`)
 *   branch          string     the PR branch
 *   pr              string     optional PR number or URL (context only)
 *   kind            string     optional 'ci' (default) or 'conflict'
 *   check           { name, os?, log?, logPath?, url? }  kind ci: the failing check with its log text, a saved log file or a run URL
 *   base            string     optional, kind conflict: the base ref to merge, e.g. "origin/main"
 *   head            string     the head commit the check failed on, or the PR head the conflict is against
 *   register        string     optional path of the project's flake register or failure-signature register
 *   known           boolean    optional: the signature matches a register entry, so the classifier runs at Economy
 *   securityBoundary boolean   optional: the fix touches a security boundary, so the critic runs at Frontier
 *   prior           [string]   optional earlier gate findings the fix must not reopen
 *   noBuilds        boolean    optional: the machine is CPU-bound; skip builds and heavy tests and rely on CI
 *   ceiling         string     optional capability ceiling: light (Economy), balanced (Specialist) or heavy (Frontier); clamps every stage's model
 *   tier            number     optional intensity 1-3 (default 2): critic rounds 1, 3 or 5 unless maxRounds is set
 *   maxRounds       number     optional fix and review rounds
 *   checks          [object]   optional, kind ci: every failing job of the head, each { name, os?, log?, logPath?, url? }; classified in one pass (instead of check)
 *   worktreeHead    string     optional: the PR worktree's current head; when it differs from head the failure is stale and no agent runs
 *   preflight       [string]   optional commands the implementer runs under a hardware lock lease before finishing, e.g. "cargo fmt --check"; a refused lease returns unverified
 *   slotAssignment  { name, file, from, to }  optional: a rename the implementer applies and verifies by grep (slotLeftovers must be 0 or the round fails)
 *
 * returns {
 *   kind, class: 'flake' | 'infra' | 'real' | 'unknown' | null (conflict),
 *   status: 'fixed' | 'unverified' | 'rerun-recommended' | 'unconverged' | 'failed' | 'skipped-stale',
 *   commit, head: (the reviewed head commit; null when no fix ran), worktree,
 *   rounds: [{ round, confirmed: [{ id, severity, title, location, fix }] }],
 *   open: [finding], rerun: [check name], registerEntry: (a proposed new flake entry, unwritten, or null),
 *   ciMustCover: [check name or preflight command] when a lease was refused (CI must cover them) or [],
 *   pushed: false,
 * }
 * unverified: the fix converged and was reviewed, but a lease was refused so the preflight checks did not run locally.
 * A format-only failure (the classifier sets formatOnly) runs the implementer at Economy.
 */

const a = args || {}
const KIND = a.kind === 'conflict' ? 'conflict' : 'ci'
const TIER = a.tier || 2
const MAX = a.maxRounds || (TIER >= 3 ? 5 : TIER <= 1 ? 1 : 3)
const checks = Array.isArray(a.checks) && a.checks.length ? a.checks : [a.check || {}]
const check = checks[0]
const PREFLIGHT = (Array.isArray(a.preflight) ? a.preflight : []).filter((c) => typeof c === 'string' && c.trim())
const SLOT = a.slotAssignment && typeof a.slotAssignment === 'object' ? a.slotAssignment : null
const unique = (xs) => [...new Set(xs.filter(Boolean))]
const SEV = ['critical', 'high', 'medium', 'low']
const CLASSES = ['real', 'flake', 'infra', 'unknown']

// Model per stage at the minimum capable tier (skills/dispatch/model-and-effort.md), clamped to the ceiling.
const TIER_NAMES = ['economy', 'specialist', 'frontier']
const MODELS = [TIERS.economy, TIERS.specialist, TIERS.frontier]
const CAP = { light: 0, economy: 0, balanced: 1, specialist: 1, heavy: 2, frontier: 2 }[String(a.ceiling || 'heavy').toLowerCase()] ?? 2
const pick = (want) => {
  const t = Math.min(want, CAP)
  return { model: MODELS[t], effort: t === 0 ? 'low' : t === 1 ? 'medium' : 'high', tier: TIER_NAMES[t] }
}
const CLASSIFY_AT = pick(a.known ? 0 : 1)
const FIX_AT = pick(1)
const REVIEW_AT = pick(a.securityBoundary ? 2 : 1)
if (a.securityBoundary && CAP < 2) log('fix-round: securityBoundary is set but the ceiling forbids Frontier; the critic runs at the best allowed tier')

const HW = a.noBuilds
  ? 'The machine is CPU-bound: do not run builds, test suites or linters locally; rely on CI.'
  : 'Do not run builds, test suites or linters locally unless the failing job log cannot explain the failure. In that case run only the focused reproduction. Local-model runs take a hardware lock lease (CPU, RAM, disk; GPU and VRAM for local models), queue on refusal and never bypass it.'
const NOACT = 'Never push, rerun CI, merge, comment on the PR or write the flake register.'
const logOf = (c) => (c.log ? `Log excerpt:\n${String(c.log).slice(-12000)}` : c.logPath ? `Read the saved log at ${c.logPath} (tail and error matches first).` : c.url ? `Fetch the job log from ${c.url} (tail and error matches first).` : 'No log was given: classify unknown.')
const prior = (a.prior || []).length ? `\nEarlier gate findings the fix must not reopen:\n${a.prior.map((p) => `- ${typeof p === 'string' ? p : JSON.stringify(p)}`).join('\n')}` : ''
const where = a.worktree
  ? `Work in the existing worktree ${a.worktree} (PR branch ${a.branch || '(current)'}).`
  : a.repo
    ? `Create a worktree of ${a.repo} for the PR branch ${a.branch || '(name it from the PR)'} at ${a.head || 'its head'} under the Doctrine worktree rules and work only there.`
    : 'Work in your fresh worktree on the PR branch.'

const CLASS = {
  type: 'object',
  properties: {
    class: { type: 'string', enum: CLASSES },
    confidence: { type: 'string', enum: ['high', 'medium', 'low'] },
    cause: { type: 'string' },
    signature: { type: 'string' },
    excerpt: { type: 'string' },
    formatOnly: { type: 'boolean', description: 'true only when every failing line is a formatting or lint-style diff that a formatter or a mechanical edit fixes' },
  },
  required: ['class', 'confidence', 'cause', 'signature', 'excerpt'],
}
const VERDICT = {
  type: 'object',
  properties: { agree: { type: 'boolean' }, class: { type: 'string', enum: CLASSES }, reason: { type: 'string' } },
  required: ['agree', 'class', 'reason'],
}
const DONE = {
  type: 'object',
  properties: {
    worktree: { type: 'string' },
    branch: { type: 'string' },
    commit: { type: 'string' },
    summary: { type: 'string' },
    intent: { type: 'string' },
    leaseRefused: { type: 'boolean', description: 'true when a hardware lock lease for the preflight checks was refused' },
    notRun: { type: 'array', items: { type: 'string' }, description: 'preflight checks that were not run' },
    slotLeftovers: { type: 'integer', description: 'matches of the replaced slot string still in the worktree after the rename' },
  },
  required: ['worktree', 'branch', 'commit', 'summary'],
}
const FINDINGS = {
  type: 'object',
  properties: { findings: { type: 'array', items: { type: 'object', properties: { id: { type: 'string' }, severity: { type: 'string', enum: SEV }, title: { type: 'string' }, location: { type: 'string' }, evidence: { type: 'string' }, fix: { type: 'string' } }, required: ['id', 'severity', 'title', 'location', 'evidence', 'fix'] } } },
  required: ['findings'],
}

const out = (o) => ({ kind: KIND, class: null, status: 'failed', commit: null, head: null, worktree: a.worktree || null, rounds: [], open: [], rerun: [], registerEntry: null, ciMustCover: [], pushed: false, ...o })

// A PR head that moved since the failure was recorded: the failure is stale, so no agent runs.
if (a.head && a.worktreeHead && a.head !== a.worktreeHead) {
  log(`fix-round: the PR head moved from ${a.head} to ${a.worktreeHead}; the failure is stale and no agent runs`)
  return out({ status: 'skipped-stale' })
}
if (SLOT && (!SLOT.file || !SLOT.from)) {
  return out({ status: 'failed', open: [{ id: 'slot-args', severity: 'high', title: 'slotAssignment needs file and from', location: '', evidence: JSON.stringify(SLOT), fix: 'pass { name, file, from, to }' }] })
}

log(`fix-round ${KIND}${a.pr ? ` (PR ${a.pr})` : ''}: tier ${TIER}, up to ${MAX} round(s)${KIND === 'ci' ? ', classifier first' : ''}`)

// Stage 1 (ci only): classify. Only a real failure goes on to a fix. Every failing job of the head is read in one pass.
const nameOf = (c) => `"${c.name || '(unnamed)'}"`
const CLASSIFY_HEAD = checks.length > 1
  ? `Classify the ${checks.length} failing CI checks ${checks.map(nameOf).join(', ')} together, from every log below`
  : `Classify the failing CI check ${nameOf(check)}${check.os ? ` on ${check.os}` : ''}`
const LOGS = checks.length > 1 ? checks.map((c) => `Log of ${nameOf(c)}:\n${logOf(c)}`).join('\n') : logOf(check)
let cls = null
let excerpt = ''
let fixAt = FIX_AT
if (KIND === 'ci') {
  phase('Classify')
  cls = await agent(
    `${CLASSIFY_HEAD}${a.pr ? ` (PR ${a.pr})` : ''}${a.head ? `, failed on head ${a.head}` : ''}.${a.register ? ` Compare with the register at ${a.register} first; a signature that matches an entry is a flake.` : ''}
flake: passes on rerun or depends on timing, ordering or a shared resource; infra: runner, network, quota, toolchain download or cache trouble outside the code; real: the change or its base breaks the build or a test deterministically; unknown: the evidence does not decide. Give the cause, a short exact failure signature (the decisive error line) and the decisive log excerpt. Read-only: do not rerun jobs, push, comment, merge or edit files. ${a.noBuilds ? 'Do not run builds or tests; read logs and code.' : 'Only if the job log cannot explain the failure, reproduce with a cheap focused command.'}
${LOGS}`,
    { label: `classify:${check.name || 'check'}`, phase: 'Classify', schema: CLASS, agentType: 'doctrine:debugger', model: CLASSIFY_AT.model, effort: CLASSIFY_AT.effort }
  )
  if (!cls) { log('classifier failed'); return out({ status: 'failed', open: [{ id: 'classify', severity: 'high', title: 'the classifier agent failed', location: check.name || '', evidence: '', fix: 'rerun fix-round or classify by hand' }] }) }
  excerpt = cls.excerpt
  let klass = cls.class
  // From tier 2 a flake or infra call is checked by a refuting critic: a wrong flake call hides a real failure.
  if (TIER >= 2 && (klass === 'flake' || klass === 'infra')) {
    const v = await agent(
      `Second opinion on a CI classification. Check "${check.name || ''}" was classified ${klass} (${cls.confidence}): ${cls.cause}. Excerpt: ${cls.excerpt}.
Try to refute it: could this be a deterministic failure the change introduced? Read-only: do not rerun jobs, push, comment, merge or edit files.
${LOGS}`,
      { label: `refute:${check.name || 'check'}`, phase: 'Classify', schema: VERDICT, agentType: 'doctrine:critic', model: pick(1).model, effort: pick(1).effort }
    )
    if (v && !v.agree && v.class !== klass) { klass = 'unknown'; cls = { ...cls, class: 'unknown', cause: `${cls.cause} | disputed: ${v.reason}` } }
  }
  if (klass === 'flake' || klass === 'infra') {
    return out({
      class: klass,
      status: 'rerun-recommended',
      rerun: checks.map((c) => c.name || ''),
      registerEntry: klass === 'flake' ? { signature: cls.signature, cause: cls.cause, check: check.name || '', os: check.os || null } : null,
    })
  }
  if (klass !== 'real') {
    return out({ class: 'unknown', status: 'failed', open: [{ id: 'unclassified', severity: 'medium', title: 'the failure could not be classified', location: check.name || '', evidence: cls.cause, fix: 'a doctrine:debugger reproduction before any fix' }] })
  }
}

// A mechanical format-only failure is fixed by an Economy implementer; the critic still gates the diff.
if (cls && cls.class === 'real' && cls.formatOnly === true) fixAt = pick(0)

const brief = KIND === 'ci'
  ? `Fix the failing CI ${checks.length > 1 ? 'checks' : 'check'} ${checks.length > 1 ? checks.map((c) => `"${c.name || ''}"`).join(', ') : `"${check.name || ''}"`}${check.os && checks.length === 1 ? ` (${check.os})` : ''} at its cause, not its symptom.${a.head ? ` It failed on head ${a.head}.` : ''}
Cause found: ${cls.cause}
Decisive log excerpt:
${excerpt}
Add or keep a test that would have caught it. Do not skip, weaken or loosen any test and do not widen a tolerance; if an old expectation was truly wrong, say why in the commit message. Change nothing beyond the failure.`
  : `Resolve the merge conflict of the PR branch against ${a.base || 'origin/main'}${a.head ? ` (PR head ${a.head})` : ''}: merge the base into the branch, resolve every conflict, and record in the commit message what each side intended and why the resolution keeps both intents. Do not drop either side's behaviour silently. Change nothing beyond the conflict.`
// Preflight checks run under a lease when one can be had; a refused lease is reported, never waited on, and CI must cover them.
const PREFLIGHT_RULE = !a.noBuilds && PREFLIGHT.length
  ? `\nBefore you finish, run these preflight checks in the worktree. Before acquiring a Doctrine-managed lease, read the owner override file per guides/owner-overrides.md. If it sets builds_use_hardware_lock: false, skip the explicit lease for build commands only. Still honor any host-enforced lock or refusal. Otherwise use the normal lease. Checks: ${PREFLIGHT.map((c) => `\`${c}\``).join(', ')}. This round does not wait for a lease: if it is refused, do not run them, set leaseRefused to true and list each one you did not run in notRun.`
  : ''
const repoLine = a.repoKey ? `repo: ${a.repoKey}\n` : ''
const SLOT_RULE = SLOT
  ? `\nApply the slot assignment "${SLOT.name || 'slot'}": in ${SLOT.file}, change "${SLOT.from}" to "${SLOT.to}" and nothing else. Then search the worktree for "${SLOT.from}" and report the matches left as slotLeftovers (0 when none).`
  : ''
const SLOT_CHECK = SLOT ? `\n4. The slot assignment: search ${SLOT.file} and the rest of the worktree for "${SLOT.from}"; any remaining match is a finding.` : ''
const RULES = `${prior}${PREFLIGHT_RULE}${SLOT_RULE}\nFollow your Doctrine implementer profile. Commit at each working milestone; ${NOACT} ${HW} Report the commit SHA. Root pushes the reviewed SHA and CI judges it.`

const rounds = []
let open = []
let converged = false
let head = null
let leaseRefused = false
let notRun = []
let slotFailed = false
for (let round = 1; round <= MAX; round++) {
  phase('Fix')
  const fixed = await agent(
    round === 1
      ? `${repoLine}${brief}\n${where}${RULES}\nReturn the absolute worktree path, the branch, the new head commit SHA, a summary${KIND === 'conflict' ? ' and the intent of each side as one text' : ''}.`
      : `${repoLine}The critic found problems in the fix commit ${head.commit} in the worktree ${head.worktree} on branch ${head.branch}. Fix each at its cause; do not weaken tests.\n${JSON.stringify(open, null, 1)}\nOriginal task: ${brief}${RULES}\nReturn the same worktree and branch, the new head SHA and a summary.`,
    { label: `fix:r${round}`, phase: 'Fix', schema: DONE, agentType: 'doctrine:implementer', model: fixAt.model, effort: fixAt.effort, taskId: `${a.branch || 'fix-round'}/fix-r${round}`, ...(a.worktree || a.repo ? {} : { isolation: 'worktree' }) }
  )
  if (!fixed) {
    log(`fix round ${round}: the implementer failed; stopping`)
    open = [...open, { id: `fix-failed-r${round}`, severity: 'high', title: 'the fix agent failed; the head is not fixed or not reviewed', location: head ? head.commit : '', evidence: 'no result from the implementer', fix: 'rerun fix-round or fix by hand' }]
    break
  }
  head = fixed
  if (fixed.leaseRefused) leaseRefused = true
  notRun = unique([...notRun, ...(Array.isArray(fixed.notRun) ? fixed.notRun : [])])
  if (SLOT && fixed.slotLeftovers !== 0) {
    log(`fix round ${round}: the slot string "${SLOT.from}" was not fully replaced; the round fails`)
    open = [{ id: `slot-leftover-r${round}`, severity: 'high', title: `slot string "${SLOT.from}" is left in the worktree or was not reported`, location: SLOT.file, evidence: `slotLeftovers: ${fixed.slotLeftovers === undefined ? 'missing' : fixed.slotLeftovers}`, fix: 'apply the slot assignment at every place it names' }]
    slotFailed = true
    break
  }
  phase('Review')
  const review = await agent(
    `CI fix round ${round}: review ONLY the fix diff (the commits since ${a.head || 'the failing head'}) on branch ${head.branch} (head ${head.commit}) in ${head.worktree}. Read-only: do not edit, commit, push or merge; no builds.
Task the fix answers: ${brief}${KIND === 'conflict' ? `\nThe implementer recorded: ${head.intent || head.summary}` : ''}
Check:
1. The fix addresses the cause the log shows, not only the symptom.
2. No test is skipped, weakened or loosened, no tolerance widened and no check turned off, unless the commit explains why the old expectation was wrong; otherwise that is an acceptance-changing finding. A security control relaxed to pass is a finding for root, never accepted.
3. The fix does not reopen the earlier findings and does not change behaviour beyond the failure.${prior}${SLOT_CHECK}
Return the findings (empty when none) and no improvements: this is a CI fix round, not an improvement pass.`,
    { label: `critic:r${round}`, phase: 'Review', schema: FINDINGS, agentType: 'doctrine:critic', model: REVIEW_AT.model, effort: REVIEW_AT.effort }
  )
  if (!review) {
    log(`critic round ${round} failed; stopping unconverged`)
    open = [{ id: `review-failed-r${round}`, severity: 'high', title: 'review failed: the fix commit was not reviewed', location: head.commit, evidence: 'no result from the critic', fix: 'rerun the review before pushing' }]
    break
  }
  open = review.findings
  rounds.push({ round, confirmed: open.map(({ id, severity, title, location, fix }) => ({ id, severity, title, location, fix })) })
  if (!open.length) { converged = true; break }
}

if (!head) return out({ class: cls ? cls.class : null, status: 'failed', open })
const coverList = unique([...checks.map((c) => c.name), ...PREFLIGHT, ...notRun])
const status = slotFailed ? 'failed' : !converged ? 'unconverged' : leaseRefused ? 'unverified' : 'fixed'
return out({
  class: cls ? cls.class : null,
  status,
  commit: head.commit,
  head: head.commit,
  worktree: head.worktree,
  rounds,
  open,
  ciMustCover: leaseRefused ? (coverList.length ? coverList : ['every required check on the PR head']) : [],
})
