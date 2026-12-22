export const meta = {
  name: 'debug-failure',
  description: 'Doctrine failure investigation: locate, reproduce and test hypotheses with a ledger, refute the leading causal chain, optionally prove it on the old and the repaired revision and draft an incident record; proposes the smallest repair, edits nothing',
  whenToUse: 'A defect, regression, exception, intermittent failure or incident whose cause is not yet established: get a reproduction, a causal chain with evidence and a repair proposal for root to route.',
  phases: [
    { title: 'Locate', detail: 'an explorer maps the code, recent changes and reproduction hints' },
    { title: 'Investigate', detail: 'one debugger per hypothesis family reproduces and keeps a hypothesis ledger' },
    { title: 'Refute', detail: 'a critic tries to refute the leading causal chain' },
    { title: 'Prove', detail: 'a regression reproduction run on the old and the repaired revision' },
    { title: 'Record', detail: 'a documenter drafts the incident record when incident is true' },
  ],
}

// doctrine:tiers:begin
const TIERS = (typeof tiers !== 'undefined' && tiers) || {"economy":"haiku","specialist":"sonnet","frontier":"opus"}
// doctrine:tiers:end

/*
 * Imperium Doctrine built-in workflow: debug-failure. It investigates and proposes; it never edits product code,
 * Class: procedure. Nesting: none (no child workflows).
 * commits, pushes, merges, mitigates a live system or declares the symptom resolved. Root chooses to repair (the
 * repair goes to an implementer through implement-node) and decides when the symptom is resolved.
 *
 * A defect's outcome is a GitHub issue in the affected repository, never a roadmap or plan node: the script returns
 * the issue text as `issue` (title, body with observed, expected, cause, proposed repair and boolean acceptance
 * checks, and labels ['bug']) for root to file. Issue text in a public repository is world-readable, so it carries no local
 * paths, usernames, machine specifics, private names, session ids, tokens or keys. A security defect gets no public
 * issue (see Issue visibility); its private record uses the `security` label. The script files nothing.
 *
 * Swarm size: default is one debugger and one critic (with the explorer, 3 agents). hypotheses: 3 adds debuggers;
 * oldRev and newRev add a tester and a validator; incident adds a documenter. Tier 1 is 2 agents (one debugger, one
 * critic; no explorer, no proof, no record).
 *
 * args (object):
 *   symptom     string   the observed failure (required)
 *   expected    string   optional expected behaviour
 *   repro       string   optional reproduction steps, command or evidence locators
 *   repo        string   optional absolute checkout path
 *   build       string   optional build id or commit the failure was seen on (the issue's Observed section names it;
 *                        when neither build nor a revision is known the issue says "unknown (fill in before filing)")
 *   oldRev      string   optional revision that shows the failure (the old revision)
 *   newRev      string   optional revision with the repair applied (the repaired revision)
 *   incident    boolean  optional: also draft an incident record (tier 2 and up)
 *   hypotheses  number   optional debuggers, one per hypothesis family (default 1; at most 3, and 1 at tier 1)
 *   ceiling     string   optional light | balanced | heavy (case-insensitive; default heavy, as in fix-round): clamps every stage's model
 *                        (light = Economy, balanced = Specialist, heavy = Frontier); a clamped stage is logged
 *   models      { economy, specialist, frontier }  optional host model names (defaults to the host models for those tiers)
 *   tier        number   optional intensity 1-3 (default 2); tier 3 adds a second, independent refuting critic
 *
 * Models by stage, at the minimum capable tier: Locate Economy; Investigate Specialist (root re-runs with a
 * Frontier model only after a recorded capability gap); Refute Specialist; Prove tester Specialist, validator
 * Economy; Record Specialist.
 *
 * returns {
 *   cause, confidence: 'high' | 'medium' | 'low', causalChain: [string], evidence: [string],
 *   rejected: [{ hypothesis, why }],
 *   repair: the smallest repair as a proposal (never applied),
 *   regression: { test, failsOnOld, passesOnNew } | null,   null carries regressionReason
 *   regressionReason,
 *   incidentRecord,                  a draft (timeline, impact, causal chain, action items) or null
 *   unresolved: [string] (open questions, refutations, skipped stages),
 *   issue: { title, body, labels } | null (the issue text of the defect for root to file, or null with no investigation result),
 *   pushed: false,
 * }
 */

const a = (args && typeof args === 'object' && !Array.isArray(args)) ? args : { symptom: String(args || '') }
const TIER = a.tier || 2
const HYP = Math.max(1, Math.min(TIER <= 1 ? 1 : 3, Math.floor(a.hypotheses || 1)))
const MODELS = { economy: TIERS.economy, specialist: TIERS.specialist, frontier: TIERS.frontier, ...(a.models || {}) }
const RANK = { economy: 0, specialist: 1, frontier: 2 }
const CEIL = { light: 0, economy: 0, balanced: 1, specialist: 1, heavy: 2, frontier: 2 }[String(a.ceiling || 'heavy').toLowerCase()] ?? 2
const NAMES = ['economy', 'specialist', 'frontier']
const where = a.repo ? ` The checkout is ${a.repo}.` : ''
const RULES = 'Read-only on product code: do not edit product files, commit, push, merge, tag or publish, and do not mutate any live system. Builds, tests and local-model runs take a hardware lock lease (cpu, ram and disk), queue on refusal and never bypass it. Never use git stash; use a temporary git worktree for any other revision.'
const unresolved = []

/** Model and effort for a stage: the wanted tier, clamped to the ceiling (logged once per stage). */
const stage = (name, want, effort) => {
  const r = Math.min(RANK[want], CEIL)
  if (r < RANK[want]) log(`ceiling ${a.ceiling}: ${name} runs at ${NAMES[r]} instead of ${want}`)
  return { model: MODELS[NAMES[r]], effort }
}

const STR = { type: 'string' }
const STRS = { type: 'array', items: STR }
const LOCATE = {
  type: 'object',
  properties: { files: STRS, entrypoints: STRS, recentChanges: STRS, reproHints: STRS },
  required: ['files', 'entrypoints', 'recentChanges', 'reproHints'],
}
const FINDING = {
  type: 'object',
  properties: {
    family: STR,
    reproduced: { type: 'boolean' },
    reproduction: STR,
    ledger: {
      type: 'array',
      items: {
        type: 'object',
        properties: { hypothesis: STR, supporting: STR, contradicting: STR, check: STR, result: { type: 'string', enum: ['confirmed', 'rejected', 'open'] } },
        required: ['hypothesis', 'supporting', 'contradicting', 'check', 'result'],
      },
    },
    cause: STR,
    confidence: { type: 'string', enum: ['high', 'medium', 'low'] },
    causalChain: STRS,
    evidence: STRS,
    repair: STR,
    unresolved: STRS,
  },
  required: ['family', 'reproduced', 'reproduction', 'ledger', 'cause', 'confidence', 'causalChain', 'evidence', 'repair', 'unresolved'],
}
const REFUTE = {
  type: 'object',
  properties: { refuted: { type: 'boolean' }, counter: STR, gaps: STRS, confidence: { type: 'string', enum: ['high', 'medium', 'low'] } },
  required: ['refuted', 'counter', 'gaps', 'confidence'],
}
const TEST = {
  type: 'object',
  properties: { test: STR, command: STR, path: STR, patch: STR },
  required: ['test', 'command', 'path', 'patch'],
}
const PROOF = {
  type: 'object',
  properties: { failsOnOld: { type: 'boolean' }, passesOnNew: { type: 'boolean' }, evidence: STR },
  required: ['failsOnOld', 'passesOnNew', 'evidence'],
}
const RECORD = { type: 'object', properties: { record: STR }, required: ['record'] }

const RANKC = { high: 2, medium: 1, low: 0 }
const brief = `Symptom: ${a.symptom || '(not given)'}${a.expected ? `\nExpected: ${a.expected}` : ''}${a.repro ? `\nReproduction given: ${a.repro}` : ''}${a.oldRev ? `\nLast known working revision: ${a.oldRev}` : ''}${a.newRev ? `\nRevision with the repair (or failing revision under test): ${a.newRev}` : ''}${where}`

// Locate: tier 2 and up only; tier 1 spends its agents on the investigation and the refutation.
let map = null
if (TIER >= 2) {
  phase('Locate')
  map = await agent(
    `Locate the code and evidence for a failure investigation. Map the files and entry points involved, the recent changes touching them (between the revisions when given) and any hints for a smallest reproduction. Return exact locators; do not diagnose. ${RULES}\n${brief}`,
    { label: 'locate', phase: 'Locate', schema: LOCATE, agentType: 'doctrine:explorer', ...stage('Locate', 'economy', 'low') }
  )
} else {
  unresolved.push('tier 1: no locate stage')
}
const hints = map ? `\nLocator map: ${JSON.stringify(map)}` : ''

// Investigate: one debugger per hypothesis family, each reproducing and keeping a ledger.
log(`${HYP} debugger${HYP > 1 ? 's' : ''} (tier ${TIER})`)
phase('Investigate')
const families = Array.from({ length: HYP }, (_, i) => i + 1)
const found = (await parallel(families.map((n) => () => agent(
  `Investigate this failure to its cause. Reproduce with the smallest representative case first (if reproduction is unavailable, preserve the evidence and mark conclusions provisional). Keep a compact hypothesis ledger: candidate cause, supporting and contradicting evidence, the discriminating check and its result. Change one factor at a time and measure frequency for intermittent failures. ${HYP > 1 ? `You are investigator ${n} of ${HYP}: pursue hypothesis family ${n} (choose a family distinct from the others: for example input and data, state and ordering, environment and dependencies); say which family you took in \`family\`. ` : ''}Give the causal chain from trigger to symptom, evidence locators, and the smallest repair as a proposal only (distinguish a workaround from a root-cause fix). ${RULES}\n${brief}${hints}`,
  { label: `investigate:${n}`, phase: 'Investigate', schema: FINDING, agentType: 'doctrine:debugger', ...stage('Investigate', 'specialist', 'medium') }
)))).filter(Boolean)

if (!found.length) {
  return { cause: null, confidence: 'low', causalChain: [], evidence: [], rejected: [], repair: null, regression: null, regressionReason: 'no investigation result', incidentRecord: null, unresolved: ['every debugger failed'], issue: null, pushed: false }
}
const lead = found.slice().sort((x, y) => (RANKC[y.confidence] - RANKC[x.confidence]) || ((y.reproduced ? 1 : 0) - (x.reproduced ? 1 : 0)))[0]
for (const f of found) for (const u of f.unresolved || []) unresolved.push(u)
if (!lead.reproduced) unresolved.push('the failure was not reproduced; the cause is provisional')
const rejected = found.flatMap((f) => (f.ledger || []).filter((l) => l.result === 'rejected').map((l) => ({ hypothesis: l.hypothesis, why: l.contradicting || l.check })))
for (const f of found) if (f !== lead) rejected.push({ hypothesis: f.cause, why: `a competing chain (${f.confidence}) was outranked by the leading one` })

// Refute: a critic tries to break the leading chain; tier 3 adds an independent second critic.
phase('Refute')
const lenses = TIER >= 3
  ? ['Attack the causal links: is each step supported by evidence, or inferred?', 'Attack the alternatives: is there a simpler or different cause that explains the same evidence, and was any contradicting evidence ignored?']
  : ['Try to refute the chain: is each step supported by evidence, does a simpler or different cause explain the same evidence, and was any contradicting evidence ignored?']
const verdicts = (await parallel(lenses.map((lens, i) => () => agent(
  `Refute the leading causal chain of a failure investigation. ${lens} A symptom that stops after a change, or one successful rerun, does not establish a cause. Return refuted true only with a concrete counter-explanation or a missing link; list evidence gaps.
Cause: ${lead.cause} (${lead.confidence}, reproduced: ${lead.reproduced})
Chain: ${lead.causalChain.join(' -> ')}
Evidence: ${lead.evidence.join('; ')}
Rejected so far: ${JSON.stringify(rejected)}
${RULES}\n${brief}`,
  { label: `refute:${i + 1}`, phase: 'Refute', schema: REFUTE, agentType: 'doctrine:critic', ...stage('Refute', 'specialist', 'medium') }
)))).filter(Boolean)
let confidence = (!lead.reproduced && lead.confidence === 'high') ? 'medium' : lead.confidence
for (const v of verdicts) {
  for (const g of v.gaps || []) unresolved.push(g)
  if (v.refuted) {
    unresolved.push(`refutation: ${v.counter}`)
    confidence = 'low'
  } else if (RANKC[v.confidence] < RANKC[confidence]) {
    confidence = v.confidence
  }
}
if (!verdicts.length) unresolved.push('the refuting critic returned nothing; the chain is unrefuted, not confirmed')

// Prove: a regression reproduction, run on the old and the repaired revision (tier 2 and up, both revisions given).
let regression = null
let regressionReason = null
if (TIER <= 1) {
  regressionReason = 'tier 1 skips the regression proof'
} else if (!(a.oldRev && a.newRev)) {
  regressionReason = 'oldRev and newRev were not both given'
} else {
  phase('Prove')
  const t = await agent(
    `Write one minimal regression reproduction for this cause: a test that fails while the cause is present and passes once the repair is in. Put it only under the project's test paths (or a scratch path) and do not touch product code or commit. Then capture it as a patch (a unified diff that adds the test file, for example from git diff after git add -N) and delete the file again so the checkout is left clean. Return the test name, the exact command that runs it, its path and the full patch text.
Cause: ${lead.cause}\nChain: ${lead.causalChain.join(' -> ')}\nProposed repair: ${lead.repair}\n${RULES}\n${brief}`,
    { label: 'regression-test', phase: 'Prove', schema: TEST, agentType: 'doctrine:tester', ...stage('Prove', 'specialist', 'medium') }
  )
  if (!t) {
    regressionReason = 'the tester returned nothing'
  } else {
    const p = await agent(
      `Run the regression reproduction on both revisions and report the observed outcomes without repairing anything. Use a temporary git worktree per revision (never git stash), and apply this patch with git apply in each worktree before running, since the test exists in neither revision: the patch is
${t.patch}
Test: ${t.test}; command: ${t.command}; path: ${t.path}. failsOnOld is true when the reproduction fails on ${a.oldRev} (the old revision) and passesOnNew is true when it passes on ${a.newRev} (the repaired revision). Give the evidence (command output excerpts). ${RULES}\n${brief}`,
      { label: 'regression-run', phase: 'Prove', schema: PROOF, agentType: 'doctrine:validator', ...stage('Prove', 'economy', 'low') }
    )
    if (!p) regressionReason = 'the validator returned nothing'
    else {
      regression = { test: t.test, failsOnOld: p.failsOnOld, passesOnNew: p.passesOnNew }
      if (!p.failsOnOld || !p.passesOnNew) unresolved.push(`regression proof incomplete: ${p.evidence}`)
    }
  }
}

// Record: an incident record draft; writes no file.
let incidentRecord = null
if (a.incident) {
  if (TIER <= 1) {
    unresolved.push('tier 1 skips the incident record')
  } else {
    phase('Record')
    const r = await agent(
      `Draft the incident record as text (write no file): timeline (detection, decisions and actions with time and actor, mitigation, recovery and observation window, each with an evidence locator), impact (affected users, services, data and duration; measured, or marked estimated), causal chain (trigger, root cause and contributing factors, each marked confirmed or hypothesis) and action items (owner, due point, verification check). Mark anything not in the evidence as unknown; do not invent times or impact.
Cause: ${lead.cause} (${confidence})\nChain: ${lead.causalChain.join(' -> ')}\nEvidence: ${lead.evidence.join('; ')}\nRegression: ${JSON.stringify(regression)}\nOpen: ${unresolved.join('; ')}\n${RULES}\n${brief}`,
      { label: 'incident-record', phase: 'Record', schema: RECORD, agentType: 'doctrine:documenter', ...stage('Record', 'specialist', 'medium') }
    )
    incidentRecord = r ? r.record : null
    if (!r) unresolved.push('the documenter returned nothing')
  }
}

// Issue: the defect's outcome is filed as a GitHub issue, never as a plan or roadmap node; the text is returned for root to file.
const oneLine = (s) => String(s || '').replace(/\s+/g, ' ').trim()
const checks = [
  `The symptom no longer occurs on the repaired revision: ${oneLine(a.repro) || 'the reproduction steps above'} gives the expected result`,
  regression
    ? `The regression test \`${regression.test}\` fails on the last failing revision and passes on the repaired one`
    : 'A regression test for this cause fails before the repair and passes after it',
]
const issue = {
  title: `Bug: ${oneLine(a.symptom).slice(0, 80) || '(symptom not given)'}`,
  body: [
    `## Observed\n${oneLine(a.symptom) || '(not given)'}\n\nBuild or commit: ${oneLine(a.build) || [a.oldRev, a.newRev].filter(Boolean).join(' / ') || 'unknown (fill in before filing)'}${a.repro ? `\n\nReproduction: ${oneLine(a.repro)}` : ''}${a.oldRev ? `\n\nLast known working revision: ${a.oldRev}` : ''}${a.newRev ? `\n\nFailing or repaired revision: ${a.newRev}` : ''}`,
    `## Expected\n${oneLine(a.expected) || '(not given)'}`,
    `## Cause\n${lead.cause} (confidence: ${confidence}${lead.reproduced ? '' : '; not reproduced, so provisional'})\n\nCausal chain: ${lead.causalChain.join(' -> ')}`,
    `## Proposed repair\n${String(lead.repair || '').trim() || 'No repair established yet; see the hypothesis ledger.'}`,
    `## Acceptance checks\n${checks.map((c) => `- [ ] ${c}`).join('\n')}`,
  ].join('\n\n'),
  labels: ['bug'],
}

return {
  cause: lead.cause,
  confidence,
  causalChain: lead.causalChain,
  evidence: lead.evidence,
  rejected,
  repair: lead.repair,
  regression,
  regressionReason,
  incidentRecord,
  unresolved,
  issue,
  pushed: false,
}
