export const meta = {
  name: 'implement-node',
  description: 'Implement and review a node once, then return its PR ownership and any outstanding work',
  whenToUse: 'Before building a plan node as one PR, prepare its worktree brief and independent review for root.',
  phases: [
    { title: 'Implement', detail: 'one initial implementer creates the node in its worktree' },
    { title: 'Review', detail: 'one independent critic reviews the initial head' },
    { title: 'Handoff', detail: 'return the proposed implementation and review work to root to bind reusable workers' },
  ],
}

// doctrine:tiers:begin
const TIERS = (typeof tiers !== 'undefined' && tiers) || {"economy":"haiku","specialist":"sonnet","frontier":"opus"}
// doctrine:tiers:end

/*
 * Imperium Doctrine built-in workflow: implement-node.
 * Class: procedure. Nesting: none (no child workflows).
 * Runs the initial PR pair only. When root will bind resumable workers itself, handoffOnly prepares an assignment without dispatching.
 * Tier 1 keeps the caller's maximum cap of 3 agents, with one implementer and one critic.
 *
 * args (object):
 *   id          string     node ID
 *   brief       string     goal, scope and owned paths
 *   acceptance  [string]   boolean checks verifiable by named observations
 *   handoffOnly boolean    optional prepare the brief before root binds the host workers
 *   owners      { ... }     optional root-recorded implementer and critic host locators
 *   completion  { ... }     optional reviewed and current head/base, worktree and resolved evidence from root
 *   branch      string     feature branch
 *   repo        string     optional absolute repository path
 *   repoKey     string     optional stable owner/repository for writer-cap enforcement
 *   base        string     optional base ref (default origin/main)
 *   worktree    string     optional assigned worktree
 *   checks      [string]   optional focused checks to run in hosted CI
 *   noBuilds    boolean    optional skip local builds and tests
 *   tier        number     optional intensity 1-3 (default 2)
 *   maxRounds   number     optional maximum critic rounds
 *   agentBudget number     optional host agent limit
 *   close       boolean    optional ask root for PR copy and lesson candidates
 *   model       string     optional implementer model
 *   criticModel string     optional critic model
 *   improve     boolean | string  optional improvement pass (or "force")
 *   combined    boolean    optional combined review and improvement pass
 *   diffLines   number     optional changed-line count supplied by root or the implementer
 *   diffKind    string     optional implementation, mechanical, docs or policy
 * returns {
 *   id, status: 'handoff' | 'converged' | 'unconverged' | 'failed', branch, worktree, commit, pr, acceptance, rounds, open, fixedUnreviewed, pushed,
 *   handoff: (optional worker task locators, current head, findings and next action),
 *   close, improvements, outOfScope, skipped, diffLines: optional close and improvement results,
 * }
 */

const a = args || {}
const id = a.id || 'node'
const TIER = a.tier || 2
const MAX = a.maxRounds || (TIER >= 3 ? 5 : TIER <= 1 ? 1 : 3)
const BUDGET = a.agentBudget ?? (TIER <= 1 ? 3 : Infinity)
const base = a.base || 'origin/main'
// Owner rule 2026-12-21 (minimum capable model) supersedes the plan's per-stage tiers: economy everywhere by default, raised by args.
const MODEL = a.model || TIERS.economy
const CRITIC_MODEL = a.criticModel || TIERS.economy
const SEV = ['critical', 'high', 'medium', 'low']
const acceptance = (a.acceptance || []).map((c, i) => `${i + 1}. ${c}`).join('\n') || '(none given: write them from the brief before coding and report them)'
const HW = a.noBuilds
  ? 'The machine is CPU-bound: do not run builds, test suites or linters locally; rely on CI.'
  : 'Do not run builds, test suites or linters locally for routine validation: rely on CI. Local-model runs take a hardware lock lease (CPU, RAM, disk; GPU and VRAM for local models), queue on refusal and never bypass it.'
const checks = (a.checks || []).length ? ` CI judges these checks on the pushed branch; do not run them locally${a.noBuilds ? '' : ' unless a CI-first checks exception applies'}: ${a.checks.join('; ')}.` : ''
const TEXT_RULE = 'Pull request text and commit messages go on standard input (git commit -F -, --body-file -) or in a file named after the repository, pull request (the branch until a number exists) and task, never a common name: parallel leaves share a temp folder. After every pull request create or edit, read the body back (gh pr view --json title,body), check that it describes this pull request, and report a mismatch.'
const RULES = `Follow your Doctrine implementer profile. Commit at each working milestone. When the work is committed, push your feature branch only, to an explicit destination (HEAD:refs/heads/<branch>, with -u the first time), and open a draft PR against ${base.replace(/^origin\//, '')} if none is open yet (gh pr create --draft), with a description of the goals, scope, validation and the node ID; later commits just push to the same branch. Every node PR, on a release train or based on main, adds exactly one file, changelog.d/<node-id-slug>.md (skills/operations/release.md#changelog-fragments), and does not edit CHANGELOG-<x.y>.md. Never push the default or integration branch, force, delete or push tags, mark the PR ready, merge, or push to another branch: root owns the critic gate, readiness, Auto-fix, CI fix rounds and the merge. ${HW} Cite the PR run for the pushed SHA as your validation. ${TEXT_RULE}${checks}`

const DONE = {
  type: 'object',
  properties: { worktree: { type: 'string' }, branch: { type: 'string' }, commit: { type: 'string' }, pr: { type: 'string' }, summary: { type: 'string' }, acceptance: { type: 'array', items: { type: 'object', properties: { check: { type: 'string' }, pass: { type: 'boolean' } }, required: ['check', 'pass'] } } },
  required: ['worktree', 'branch', 'commit', 'pr', 'summary', 'acceptance'],
}
const FINDINGS = {
  type: 'object',
  properties: { findings: { type: 'array', items: { type: 'object', properties: { id: { type: 'string' }, severity: { type: 'string', enum: SEV }, title: { type: 'string' }, location: { type: 'string' }, evidence: { type: 'string' }, fix: { type: 'string' } }, required: ['id', 'severity', 'title', 'location', 'evidence', 'fix'] } } },
  required: ['findings'],
}
const IMPROVE_ITEM = { type: 'object', properties: { rank: { type: 'number' }, title: { type: 'string' }, benefit: { type: 'string' }, cost: { type: 'string' }, risk: { type: 'string' }, change: { type: 'string' }, location: { type: 'string' } }, required: ['rank', 'title', 'benefit', 'cost', 'risk', 'change', 'location'] }
const IMPROVE_FIELDS = { improvements: { type: 'array', items: IMPROVE_ITEM }, outOfScope: { type: 'array', items: { type: 'string' } } }
const FINDINGS_IMPROVE = { type: 'object', properties: { ...FINDINGS.properties, ...IMPROVE_FIELDS }, required: FINDINGS.required }
const ASK_IMPROVE = ' Also return at most 3 ranked in-scope improvements (rank 1 is best; benefit, cost, risk, the smallest change and a location path:line), and list ideas outside the node scope in outOfScope. Improvements never replace findings.'
const KIND = ['mechanical', 'docs', 'policy'].includes(a.diffKind) ? a.diffKind : 'implementation'
const topThree = (list) => [...(list || [])].sort((x, y) => x.rank - y.rank).slice(0, 3)
const uniq = (list) => [...new Set(list || [])]

const repoLine = a.repoKey ? `repo: ${a.repoKey}\n` : ''
const where = a.worktree
  ? `Work in the existing worktree ${a.worktree}.`
  : a.repo
    ? `Create a worktree of ${a.repo} for branch ${a.branch || `a new branch named for ${id}`} from ${base} under the Doctrine worktree rules (the project's worktree location) and work only there.`
    : `You run in a fresh worktree: create branch ${a.branch || `a new branch named for ${id}`} from ${base} in it.`
const implementerBrief = `Implement plan node ${id}.
${repoLine}${where}
Brief:
${a.brief || '(no brief given: stop and report blocked)'}
Acceptance checks:
${acceptance}
${RULES}
Return the absolute worktree path, the branch, the head commit SHA, the draft PR URL, a short summary and each acceptance check with pass true or false.`

const criticTask = `${id}/gate-impl-r1`
const owners = a.owners
const sha = (value) => typeof value === 'string' && /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/i.test(value)
const validOwner = (value) => typeof value === 'string' && value.trim() !== ''
  && ![id, criticTask, `implement:${id}`, `critic:${id}:r1`].includes(value)
const bound = validOwner(owners?.implementer) && validOwner(owners?.critic) && owners.implementer !== owners.critic

const ownership = (head, action, findings = []) => {
  phase('Handoff')
  return {
    action, id, repo: a.repo || null, repoKey: a.repoKey || null, base,
    branch: head?.branch || a.branch || null, worktree: head?.worktree || a.worktree || null,
    head: head?.commit || null, pr: head?.pr || null,
    owners: bound ? owners : null,
    workerTasks: { implementer: id, critic: criticTask },
    workerLabels: { implementer: `implement:${id}`, critic: `critic:${id}:r1` },
    implementerBrief: action === 'bind-pr-pair' || action === 'resume-implementer'
      ? implementerBrief.replace('When the work is committed, push your feature branch only', 'When root authorizes publication, push your feature branch only')
      : null,
    reviewBrief: a.brief, acceptance: a.acceptance || [], reportedAcceptance: head?.acceptance || [], findings,
    options: { maxRounds: MAX, agentBudget: a.agentBudget ?? null, improve: a.improve ?? false, diffLines: a.diffLines ?? null,
      combined: Boolean(a.combined), diffKind: KIND, close: Boolean(a.close),
      model: MODEL, criticModel: CRITIC_MODEL },
    next: 'Record the actual host worker handles. Task IDs and labels are locators, not resume handles. Use the same pair for fixes and delta review. Resubmit the recorded owners or completion, without rerunning initial dispatch. If the host cannot resume a role, hold the PR until root can establish a safe recorded transfer.',
  }
}

const empty = {
  id, status: 'failed', branch: a.branch || null, worktree: a.worktree || null,
  commit: null, pr: null, acceptance: [], rounds: [], open: [], fixedUnreviewed: false, pushed: false,
}
if (typeof a.brief !== 'string' || !a.brief.trim() || !a.branch) return empty
// A one-shot workflow has no proof of resumable workers. A completed review is
// reusable only when root supplies its bound pair and matching current revision.
if (a.completion) {
  const done = a.completion
  const valid = bound && done.branch === a.branch && done.baseRef === base
    && typeof done.worktree === 'string' && done.worktree.trim() !== ''
    && (!a.worktree || a.worktree === done.worktree)
    && sha(done.head) && done.reviewedHead === done.head
    && sha(done.base) && done.reviewedBase === done.base
    && Array.isArray(done.open) && done.open.length === 0
    && Array.isArray(done.acceptance) && done.acceptance.length > 0
    && done.acceptance.every((check) => check?.pass === true)
    && (a.acceptance || []).every((check) => done.acceptance.some((result) => result.check === check))
  if (!valid) return { ...empty, status: 'handoff', handoff: ownership(null, 'verify-completion') }
  return {
    ...empty, status: 'converged', worktree: done.worktree, commit: done.head, pr: done.pr || null,
    acceptance: done.acceptance, pushed: Boolean(done.pr),
    handoff: { ...ownership({ ...done, commit: done.head }, 'record-pr-pair'), reviewedBase: done.base, reviewedHead: done.head },
  }
}
if (a.owners) {
  return { ...empty, status: 'handoff', handoff: ownership(null, bound ? 'resume-implementer' : 'bind-pr-pair') }
}
if (a.handoffOnly || BUDGET < 2) {
  return { ...empty, status: 'handoff', handoff: ownership(null, 'bind-pr-pair') }
}

phase('Implement')
const head = await agent(
  implementerBrief,
  { label: `implement:${id}`, taskId: id, phase: 'Implement', schema: DONE, agentType: 'doctrine:implementer', model: MODEL, ...(a.worktree || a.repo ? {} : { isolation: 'worktree' }) }
)
if (!head?.commit || !head.worktree || !head.branch) {
  return { ...empty, handoff: ownership(null, 'recover-implementer') }
}

const IMPROVE_ON = Boolean(a.improve)
const diffLines = Number.isInteger(a.diffLines) && a.diffLines >= 0 ? a.diffLines : null
let improveSkip = null
if (IMPROVE_ON && a.improve !== 'force') {
  if (KIND === 'mechanical') improveSkip = 'mechanical'
  else if (KIND === 'docs') improveSkip = 'docs-only'
  else if (KIND === 'implementation' && diffLines === null) improveSkip = 'needs-diffstat'
  else if (KIND === 'implementation' && diffLines < 150) improveSkip = 'under-150-lines'
}
const combinedOn = IMPROVE_ON && Boolean(a.combined) && !improveSkip

const round = 1
phase('Review')
const review = await agent(
  `Critic gate, round ${round}, for plan node ${id}: review branch ${head.branch} (head ${head.commit}) against ${base} in ${head.worktree} (read-only: do not edit, commit, push or merge; no builds). Judge it against the brief and acceptance checks and find defects that could change acceptance: correctness, security, tests that do not test the claim, docs alignment, paradigm. No style nitpicks; every finding needs path:line, evidence and the smallest fix. Prefix ids with R${round}-.
Brief:
${a.brief || ''}
Acceptance checks:
${acceptance}${combinedOn ? ASK_IMPROVE : ''}`,
    { label: `critic:${id}:r${round}`, taskId: criticTask, phase: 'Review', schema: combinedOn ? FINDINGS_IMPROVE : FINDINGS, agentType: 'doctrine:critic', model: CRITIC_MODEL }
  )

const open = review?.findings || []
const rounds = review ? [{ round, raw: open.length, confirmed: [] }] : []
const failing = (head.acceptance || []).filter((c) => !c.pass)
const cleanReview = Boolean(review) && !open.length && !failing.length
const action = !review ? 'resume-pr-review' : open.length ? 'triage-pr-findings'
  : failing.length ? 'verify-acceptance' : 'bind-reviewed-pair'
const improvement = !IMPROVE_ON ? {} : improveSkip ? { improvements: [], outOfScope: [], skipped: improveSkip }
  : !cleanReview ? { improvements: [], outOfScope: [], skipped: 'not-converged' }
  : combinedOn ? { improvements: topThree(review.improvements), outOfScope: uniq(review.outOfScope) }
  : { improvements: [], outOfScope: [], skipped: 'resume-same-critic' }
const close = a.close ? { ran: false, skipped: 'root-owned', pr: null, docs: [], noImpactReason: null, lessonCandidates: [] } : null

return {
  ...empty,
  status: cleanReview ? 'handoff' : 'unconverged',
  branch: head.branch, worktree: head.worktree, commit: head.commit, pr: head.pr || null,
  acceptance: head.acceptance, rounds, open, pushed: Boolean(head.pr),
  handoff: { ...ownership(head, action, open), initialReview: review ? { head: head.commit, findingCount: open.length } : null },
  ...(close ? { close } : {}),
  ...improvement,
  ...(IMPROVE_ON && diffLines !== null ? { diffLines } : {}),
}
