export const meta = {
  name: 'implement-node',
  description: 'Doctrine node delivery: one implementer in its own worktree, then the critic loop (find, refute, fix) until convergence; the implementer pushes its own branch and opens a draft PR, returns the branch, commit and PR URL, never merges or marks ready',
  whenToUse: 'One plan node (a minor set of related edits, a few medium features or one large feature) with written acceptance checks: implement, gate and fix it to a reviewed commit on a draft PR that root then marks ready and merges.',
  phases: [
    { title: 'Implement', detail: 'one implementer in a fresh worktree commits the node' },
    { title: 'Review', detail: 'critic on the branch, then a refuting verifier on its findings' },
    { title: 'Fix', detail: 'the implementer fixes confirmed findings in the same worktree' },
    { title: 'Close', detail: 'optional: a documenter drafts the PR title and body, a scout lists lesson candidates' },
  ],
}

// doctrine:tiers:begin
const TIERS = (typeof tiers !== 'undefined' && tiers) || {"economy":"haiku","specialist":"sonnet","frontier":"opus"}
// doctrine:tiers:end

/*
 * Imperium Doctrine built-in workflow: implement-node. Swarm size: exactly 1 implementer plus 1 critic, 1 verifier
 * Class: procedure. Nesting: none (no child workflows).
 * and 1 fixer per round; rounds stop at convergence or `maxRounds`. Tier 1 caps the whole run at 3 agents. The implementer commits, pushes its own feature branch and opens a draft PR (its last step); it and the fixer never push the default or integration branch, force, push tags, mark ready or merge: root runs the gate, marks the PR ready, turns on Auto-fix and merges.
 *
 * args (object):
 *   id          string     node id, e.g. "DCT-SWARM/1"
 *   brief       string     the node's goal and scope (what to build, owned paths, interfaces)
 *   acceptance  [string]   boolean acceptance checks, each verifiable by a named command or observation
 *   repo        string     optional absolute path of the main checkout (default: the session's repository)
 *   repoKey     string     optional stable owner/repository identifier for writer-cap enforcement
 *   base        string     optional base ref (default "origin/main")
 *   branch      string     branch to create, e.g. "feat/swarm-workflows"
 *   worktree    string     optional absolute path of an existing worktree to work in (else a fresh one is made)
 *   checks      [string]   optional focused checks that PR CI judges on the pushed branch (not run locally)
 *   noBuilds    boolean    optional: the machine is CPU-bound; skip builds and heavy tests and rely on CI
 *   tier        number     optional intensity 1-3 (default 2): critic rounds 1, 3 or 5 unless maxRounds is set
 *   maxRounds   number     optional critic rounds
 *   agentBudget number     optional cap on agents in total (tier 1 default 3: implementer, critic, fixer, no verifier;
 *                          a fix made with the last agent is reported unconverged because it is not re-reviewed)
 *   close       boolean    optional (default false): after the loop, one documenter drafts the PR title and body and one
 *                          scout lists lesson candidates; needs 2 agents of budget left after the loop, so at tier 1 it is skipped unless
 *                          `agentBudget` is raised. It never pushes, opens or readies a PR or writes learning/ (the implementer already opened the draft PR).
 *   model       string     optional model for the implementer, fixer and documenter (default "economy": the lowest tier
 *                          that fits; raise it for hard nodes). Every agent() call sets a model, because an omitted one
 *                          inherits root's and runs the swarm on root's tier.
 *   criticModel string     optional model for the critic (default "economy"; raise it for security nodes). Scout and verifier
 *                          always run on economy.
 *   improve     boolean | string  optional (true, false or "force"): after convergence one critic returns at most 3 ranked in-scope improvements
 *                          and a separate out-of-scope list; skipped for mechanical edits, docs-only diffs and implementation
 *                          diffs under 150 changed lines, unless "force". At tier 1 it needs agentBudget; the diff count and the critic each take one agent
 *   combined    boolean    optional, needs improve: the critic rounds also return improvements in the same call, kept only when that round converges, else discarded
 *   diffKind    string     optional: "implementation" (default), "mechanical", "docs" or "policy" (policy text carries behavioural rules, so it is never skipped for size)
 *
 * returns {
 *   id, status: 'converged' | 'unconverged' | 'failed', branch, worktree, commit, pr, acceptance: [{ check, pass }],
 *   rounds: [{ round, raw, confirmed: [{ id, severity, title, location, fix }] }],
 *   open: [finding], fixedUnreviewed: boolean (the open findings were fixed but the fix was not re-reviewed), pushed: boolean (a draft PR was opened, so the branch is on origin; the PR URL is the evidence),
 *   close: only with `close: true` (else the key is absent), { ran: boolean, skipped?: string, pr: { title, body } | null,
 *          docs: [path], noImpactReason: string | null, lessonCandidates: [{ pattern, evidence, matchesExisting }] },
 *          for root to apply to the draft PR (marking it ready, the failure catalog and the lesson decisions stay with root)
 *   improvements: [{ rank, title, benefit, cost, risk, change, location }], outOfScope: [string] (only with improve),
 *   skipped: string (only with improve: why the pass did not run, e.g. under-150-lines, not-converged, agent-budget),
 *   diffLines: number or null (only when the diff was counted for improve)
 * }
 */

const a = args || {}
const id = a.id || 'node'
const TIER = a.tier || 2
const MAX = a.maxRounds || (TIER >= 3 ? 5 : TIER <= 1 ? 1 : 3)
// Agent budget: tier 1 is at most 3 agents in total (implementer, critic, one fixer; no separate verifier).
const BUDGET = a.agentBudget || (TIER <= 1 ? 3 : Infinity)
let spent = 0
const left = () => BUDGET - spent
const base = a.base || 'origin/main'
// Owner rule 2026-12-21 (minimum capable model) supersedes the plan's per-stage tiers: economy everywhere by default, raised by args.
// Minimum model per stage: scout and verify on economy; implement, fix and close take `model`; the critic `criticModel`.
const MODEL = a.model || TIERS.economy
const CRITIC_MODEL = a.criticModel || TIERS.economy
const SCOUT_MODEL = TIERS.economy
const SEV = ['critical', 'high', 'medium', 'low']
const acceptance = (a.acceptance || []).map((c, i) => `${i + 1}. ${c}`).join('\n') || '(none given: write them from the brief before coding and report them)'
const HW = a.noBuilds
  ? 'The machine is CPU-bound: do not run builds, test suites or linters locally; rely on CI.'
  : 'Do not run builds, test suites or linters locally for routine validation: rely on CI. Local-model runs take a hardware lock lease (CPU, RAM, disk; GPU and VRAM for local models), queue on refusal and never bypass it.'
const checks = (a.checks || []).length ? ` CI judges these checks on the pushed branch; do not run them locally: ${a.checks.join('; ')}.` : ''
const RULES = `Follow your Doctrine implementer profile. Commit at each working milestone. When the work is committed, push your feature branch only, to an explicit destination (HEAD:refs/heads/<branch>, with -u the first time), and open a draft PR against ${base.replace(/^origin\//, '')} if none is open yet (gh pr create --draft), with a description of the goals, scope, validation and the node ID; later commits just push to the same branch. Every node PR, on a release train or based on main, adds exactly one file, changelog.d/<node-id-slug>.md (skills/operations/release.md#changelog-fragments), and does not edit CHANGELOG-<x.y>.md. Never push the default or integration branch, force, delete or push tags, mark the PR ready, merge, or push to another branch: root owns the critic gate, readiness, Auto-fix, CI fix rounds and the merge. ${HW} Cite the PR run for the pushed SHA as your validation.${checks}`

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
const VERDICTS = {
  type: 'object',
  properties: { verdicts: { type: 'array', items: { type: 'object', properties: { id: { type: 'string' }, real: { type: 'boolean' }, reason: { type: 'string' } }, required: ['id', 'real', 'reason'] } } },
  required: ['verdicts'],
}
// DCT-ORIGWF/1b: improvement pass (F3) and combined round (F4). Unset arguments leave the flow below unchanged.
const IMPROVE_ITEM = { type: 'object', properties: { rank: { type: 'number' }, title: { type: 'string' }, benefit: { type: 'string' }, cost: { type: 'string' }, risk: { type: 'string' }, change: { type: 'string' }, location: { type: 'string' } }, required: ['rank', 'title', 'benefit', 'cost', 'risk', 'change', 'location'] }
const IMPROVE_FIELDS = { improvements: { type: 'array', items: IMPROVE_ITEM }, outOfScope: { type: 'array', items: { type: 'string' } } }
const IMPROVE = { type: 'object', properties: IMPROVE_FIELDS, required: ['improvements', 'outOfScope'] }
const FINDINGS_IMPROVE = { type: 'object', properties: { ...FINDINGS.properties, ...IMPROVE_FIELDS }, required: FINDINGS.required }
const STAT = { type: 'object', properties: { insertions: { type: 'number' }, deletions: { type: 'number' } }, required: ['insertions', 'deletions'] }
const ASK_IMPROVE = ' Also return at most 3 ranked in-scope improvements (rank 1 is best; benefit, cost, risk, the smallest change and a location path:line), and list ideas outside the node scope in outOfScope. Improvements never replace findings.'
const KIND = ['mechanical', 'docs', 'policy'].includes(a.diffKind) ? a.diffKind : 'implementation'
const topThree = (list) => [...(list || [])].sort((x, y) => x.rank - y.rank).slice(0, 3)
const uniq = (list) => [...new Set(list || [])]

log(`${id}: tier ${TIER}: 1 node -> 1 implementer, then up to ${MAX} critic round(s)${BUDGET < Infinity ? `, at most ${BUDGET} agents in total` : ' (1 critic + 1 verifier + 1 fixer each)'}`)

phase('Implement')
const repoLine = a.repoKey ? `repo: ${a.repoKey}\n` : ''
const where = a.worktree
  ? `Work in the existing worktree ${a.worktree}.`
  : a.repo
    ? `Create a worktree of ${a.repo} for branch ${a.branch || `a new branch named for ${id}`} from ${base} under the Doctrine worktree rules (the project's worktree location) and work only there.`
    : `You run in a fresh worktree: create branch ${a.branch || `a new branch named for ${id}`} from ${base} in it.`
spent++
let head = await agent(
  `Implement plan node ${id}.
${repoLine}${where}
Brief:
${a.brief || '(no brief given: stop and report blocked)'}
Acceptance checks:
${acceptance}
${RULES}
Return the absolute worktree path, the branch, the head commit SHA, the draft PR URL, a short summary and each acceptance check with pass true or false.`,
  { label: `implement:${id}`, phase: 'Implement', schema: DONE, agentType: 'doctrine:implementer', model: MODEL, ...(a.worktree || a.repo ? {} : { isolation: 'worktree' }) }
)
if (!head) return { id, status: 'failed', branch: a.branch || null, worktree: a.worktree || null, commit: null, pr: null, rounds: [], open: [], pushed: false }

// Improvement gating (DCT-ORIGWF/1b). The diff is counted by one Economy explorer on the implementer's branch, because a
// script has no shell; the count is taken at most once.
const IMPROVE_ON = Boolean(a.improve)
let lines
let counted = false
const countLines = async () => {
  if (!counted) {
    counted = true
    spent++
    const stat = await agent(
      `Read-only. In the worktree ${head.worktree}, run git diff --shortstat ${base}...${head.commit} and return the number of insertions and the number of deletions as whole numbers (0 when a count is absent). Do not edit, commit or push.`,
      { label: `diffstat:${id}`, phase: 'Review', schema: STAT, agentType: 'doctrine:explorer', model: SCOUT_MODEL }
    )
    lines = typeof stat?.insertions === 'number' && typeof stat?.deletions === 'number' ? stat.insertions + stat.deletions : undefined
  }
  return lines
}
let improveSkip = null
if (IMPROVE_ON) {
  if (TIER <= 1 && !a.agentBudget) improveSkip = 'tier-1-budget'
  else if (a.improve !== 'force' && KIND === 'mechanical') improveSkip = 'mechanical'
  else if (a.improve !== 'force' && KIND === 'docs') improveSkip = 'docs-only'
  else if (a.improve !== 'force' && KIND === 'implementation') {
    if (left() < 2) improveSkip = 'agent-budget'
    else {
      const n = await countLines()
      if (n !== undefined && n < 150) improveSkip = 'under-150-lines'
    }
  }
}
const combinedOn = IMPROVE_ON && Boolean(a.combined) && !improveSkip
let pool = null

const rounds = []
let open = []
let converged = false
let fixedUnreviewed = false
for (let round = 1; round <= MAX; round++) {
  if (left() < 1) { log(`${id}: agent budget (${BUDGET}) spent before critic round ${round}; the last fix is not re-reviewed`); break }
  spent++
  fixedUnreviewed = false
  const review = await agent(
    `Critic gate, round ${round}, for plan node ${id}: review branch ${head.branch} (head ${head.commit}) against ${base} in ${head.worktree} (read-only: do not edit, commit, push or merge; no builds). Judge it against the brief and acceptance checks and find defects that could change acceptance: correctness, security, tests that do not test the claim, docs alignment, paradigm. No style nitpicks; every finding needs path:line, evidence and the smallest fix. Prefix ids with R${round}-.
Brief:
${a.brief || ''}
Acceptance checks:
${acceptance}${rounds.length ? `\nEarlier rounds fixed: ${rounds.flatMap((r) => r.confirmed.map((f) => f.title)).join('; ')}` : ''}${combinedOn ? ASK_IMPROVE : ''}`,
    { label: `critic:${id}:r${round}`, phase: 'Review', schema: combinedOn ? FINDINGS_IMPROVE : FINDINGS, agentType: 'doctrine:critic', model: CRITIC_MODEL }
  )
  if (!review) { log(`${id}: critic round ${round} failed; stopping unconverged`); break }
  pool = combinedOn ? { improvements: review.improvements || [], outOfScope: review.outOfScope || [] } : null
  // Without a verifier (budget) every finding counts as confirmed.
  let confirmed = review.findings
  // The verifier runs only when the budget still leaves room for a fixer after it.
  if (review.findings.length && left() >= 2) {
    spent++
    const v = await agent(
      `Refuting verifier for the critic findings on branch ${head.branch} (head ${head.commit}) in ${head.worktree} (read-only). For EACH finding, open the code and try to refute it: is it real, reachable and in this node's scope? Default real=false when the evidence does not hold.
${JSON.stringify(review.findings, null, 1)}`,
      { label: `verify:${id}:r${round}`, phase: 'Review', schema: VERDICTS, agentType: 'doctrine:critic', model: SCOUT_MODEL }
    )
    const real = new Set((v?.verdicts || []).filter((x) => x.real).map((x) => x.id))
    // A failed verifier keeps every finding: unverified findings are fixed, not silently dropped.
    confirmed = review.findings.filter((f) => !v || real.has(f.id))
  }
  rounds.push({ round, raw: review.findings.length, confirmed: confirmed.map(({ id: fid, severity, title, location, fix }) => ({ id: fid, severity, title, location, fix })) })
  open = confirmed
  if (!confirmed.length) { converged = true; break }
  if (round === MAX && !(TIER <= 1 && left() >= 1)) { log(`${id}: ${confirmed.length} finding(s) still open after ${MAX} rounds`); break }
  if (left() < 1) { log(`${id}: agent budget (${BUDGET}) spent; ${confirmed.length} finding(s) left open`); break }
  spent++
  const fixed = await agent(
    `${repoLine}Fix the confirmed critic findings for plan node ${id} in the worktree ${head.worktree} on branch ${head.branch}. Fix each at its cause and add or keep a test that would have caught it; do not weaken tests. ${RULES}
Findings:
${JSON.stringify(confirmed, null, 1)}
Return the same worktree and branch, the new head SHA (pushed to the PR branch), the PR URL, a summary and the acceptance checks with pass true or false.`,
    { label: `fix:${id}:r${round}`, phase: 'Fix', schema: DONE, agentType: 'doctrine:implementer', model: MODEL, taskId: `${id}/fix-r${round}` }
  )
  if (!fixed) { log(`${id}: fix round ${round} failed; stopping unconverged`); break }
  head = fixed
  fixedUnreviewed = true
}

// Improvement pass (DCT-ORIGWF/1b, F3, F4): after convergence only. A combined round's improvements count only when the
// round that returned them converged; otherwise they are discarded.
let improvement = null
if (IMPROVE_ON) {
  if (improveSkip) improvement = { improvements: [], outOfScope: [], skipped: improveSkip }
  else if (!converged) improvement = { improvements: [], outOfScope: [], skipped: 'not-converged' }
  else if (combinedOn) improvement = { improvements: topThree(pool?.improvements), outOfScope: uniq(pool?.outOfScope) }
  else if (left() < 1) improvement = { improvements: [], outOfScope: [], skipped: 'agent-budget' }
  else {
    spent++
    const r = await agent(
      `Improvement pass for plan node ${id} (read-only: do not edit, commit, push or merge; no builds). The critic rounds left no open defect on branch ${head.branch} (head ${head.commit}) in ${head.worktree} against ${base}. Return at most 3 ranked in-scope improvements (rank 1 is best; benefit, cost, risk, the smallest change and a location path:line), and list ideas outside the node scope in outOfScope. Improvements are optional and never change the acceptance checks.
Brief:
${a.brief || ''}
Acceptance checks:
${acceptance}`,
      { label: `improve:${id}`, phase: 'Review', schema: IMPROVE, agentType: 'doctrine:critic', model: CRITIC_MODEL }
    )
    improvement = r ? { improvements: topThree(r.improvements), outOfScope: r.outOfScope || [] } : { improvements: [], outOfScope: [], skipped: 'improve-failed' }
  }
}

// Close stage: PR draft and lesson candidates, only on request and only when the budget holds both agents.
const CLOSE = {
  type: 'object',
  properties: {
    prTitle: { type: 'string' }, prBody: { type: 'string' },
    docsTouched: { type: 'array', items: { type: 'string' } }, noImpactReason: { type: 'string' },
  },
  required: ['prTitle', 'prBody', 'docsTouched', 'noImpactReason'],
}
const LESSONS = {
  type: 'object',
  properties: { lessonCandidates: { type: 'array', items: { type: 'object', properties: { pattern: { type: 'string' }, evidence: { type: 'string' }, matchesExisting: { type: 'boolean' } }, required: ['pattern', 'evidence', 'matchesExisting'] } } },
  required: ['lessonCandidates'],
}
let close
if (a.close) {
  if (left() < 2) {
    close = { ran: false, skipped: `agent budget (${BUDGET}) leaves ${Math.max(0, left())} agent(s); the close stage needs 2`, pr: null, docs: [], noImpactReason: null, lessonCandidates: [] }
    log(`${id}: close stage skipped: ${close.skipped}`)
  } else {
    phase('Close')
    spent += 2
    const findingsSeen = rounds.flatMap((r) => r.confirmed)
    const [doc, lessons] = await parallel([
      () => agent(
        `Close plan node ${id}: from the final diff of branch ${head.branch} (head ${head.commit}) against ${base} in ${head.worktree} and the acceptance table, write the pull request title and body (what changed and why, acceptance results, open findings, how it was verified), and align the project documentation: list the doc paths the change touches (default docs/), or give the reason there is no documentation impact. Read-only on code: do not commit, push or open a PR.
Acceptance table:
${JSON.stringify(head.acceptance)}
Open findings:
${JSON.stringify(open)}
Return prTitle, prBody, docsTouched (empty when none) and noImpactReason (empty when docs were touched).`,
        { label: `close-doc:${id}`, phase: 'Close', schema: CLOSE, agentType: 'doctrine:documenter', model: MODEL }
      ),
      () => agent(
        `Read-only. Compare the confirmed critic findings for plan node ${id} with the index of learning/failure-catalog.md in the Doctrine plugin: a finding that matches an existing entry adds evidence (matchesExisting true); a new recurring pattern becomes a candidate (matchesExisting false). Do not write to learning/: root alone records lessons. Return an empty list when nothing recurs.
Confirmed findings across rounds:
${JSON.stringify(findingsSeen)}`,
        { label: `close-lessons:${id}`, phase: 'Close', schema: LESSONS, agentType: 'doctrine:explorer', model: SCOUT_MODEL }
      ),
    ])
    close = {
      ran: !!(doc || lessons),
      pr: doc ? { title: doc.prTitle, body: doc.prBody } : null,
      docs: doc?.docsTouched || [],
      noImpactReason: doc ? doc.noImpactReason || null : null,
      lessonCandidates: lessons?.lessonCandidates || [],
    }
  }
}

const failing = (head.acceptance || []).filter((c) => !c.pass)
if (failing.length) log(`${id}: acceptance checks not passing: ${failing.map((c) => c.check).join('; ')}`)
return {
  id,
  status: converged && !failing.length ? 'converged' : 'unconverged',
  branch: head.branch,
  worktree: head.worktree,
  commit: head.commit,
  pr: head.pr || null,
  acceptance: head.acceptance,
  rounds,
  open,
  fixedUnreviewed,
  pushed: Boolean(head.pr),
  ...(close ? { close } : {}),
  ...(improvement || {}),
  ...(counted ? { diffLines: lines ?? null } : {}),
}
