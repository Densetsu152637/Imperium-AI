export const meta = {
  name: 'walk-journeys',
  description: 'Doctrine journey walk: map a diff to the affected user journeys, walk each one in the running app with one navigator (variants inside it), verify only the failing and friction steps; edits journey text only when asked; pushes nothing',
  whenToUse: 'A UI change or a UX review needs the written journeys walked in the real app: one walk per journey, and a second look only at the steps that failed or caused friction.',
  phases: [
    { title: 'Select', detail: 'one Economy explorer maps the diff to the affected journeys (skipped when journeys are given)' },
    { title: 'Walk', detail: 'one navigator per journey with its variants, one after another so they share one app instance' },
    { title: 'Verify', detail: 'one critic per journey with a fail or friction step; tier 3 adds a refuting critic' },
    { title: 'Update', detail: 'only with update: true and tier 2 or more, a documenter corrects the text of a stale journey' },
  ],
}

// doctrine:tiers:begin
const TIERS = (typeof tiers !== 'undefined' && tiers) || {"economy":"haiku","specialist":"sonnet","frontier":"opus"}
// doctrine:tiers:end

/*
 * Imperium Doctrine built-in workflow: walk-journeys. class: procedure. nesting: none (no child workflows; under
 * Claude Code it is a composite of agent stages only). It never pushes, merges, tags, publishes or commits. Journey
 * edits (update: true) are left uncommitted in the checkout for root to review. Code computes the journey results,
 * the findings, the unverified list and the verified flag; the agents only walk, judge and (on request) edit text.
 * Steps with external effects (sending, purchasing, publishing, changing shared records) are not run unless
 * externalEffects is 'sandbox'; they are listed under unverified.
 *
 * Models (the ceiling caps them; Economy haiku, Specialist sonnet, Frontier opus): explorer Economy; navigator,
 * critic and documenter Specialist. Every agent call passes `model` and `effort`. The app instance is shared by the
 * journeys of one run, so navigators run one after another and each takes its own hardware_lock lease for the app.
 *
 * args (object):
 *   target           string     the app under test: a URL, or the command that starts it
 *   revision         string     the revision under test (a commit or tag); reported back unchanged
 *   repo             string     optional absolute checkout path the diff and the journeys come from (default: the working directory)
 *   journeysDir      string     optional journey folder, default docs/journeys (one file per journey, index in its README)
 *   diff             string     optional git range; the explorer maps its changed screens to journeys (default: the full index)
 *   journeys         [string]   optional journey ids or paths to walk, in place of the explorer
 *   variants         [string]   optional variants every journey must cover (default: the ones each journey file lists)
 *   principles       string     optional project UI principles path, used for heuristic 12
 *   accounts         [string]   optional assigned test account names (never credentials)
 *   externalEffects  string     optional 'none' (default) or 'sandbox'
 *   noBuilds         boolean    optional, default true: navigators start the target with its own command and do not build
 *   update           boolean    optional, default false: a documenter corrects the text of stale journeys (tier 2 or more)
 *   ceiling          string     optional 'economy', 'specialist' or 'frontier' (default frontier): caps every model
 *   tier             number     optional intensity 1-3 (default 2): tier 1 is at most 2 agents (the explorer only when journeys are not given, and one navigator for every journey); tier 2 is one navigator per journey and one critic per journey with a fail or friction step; tier 3 adds a second, refuting critic per such journey
 *
 * returns {
 *   revision,
 *   journeys: [{ id, result, steps: [{ n, verdict, observation, evidence }], variantsCovered, variantsNotCovered }],
 *   findings: [{ id, journey, step, heuristic, severity, evidence }],
 *   journeyEdits: [{ journey, path, summary }],
 *   unverified: [string],
 *   verified: boolean,
 *   pushed: false,
 * }
 * A journey's result is fail, blocked, unverified, friction or pass, the worst of its steps (computed in code). A step
 * verdict is pass, friction, fail, blocked, unverified or disputed (the critics disagreed). verified is false at tier 1
 * and whenever anything is unverified.
 */

const a = args || {}
const TIER = a.tier || 2
const RANK = { economy: 0, specialist: 1, frontier: 2 }
const MODELS = [TIERS.economy, TIERS.specialist, TIERS.frontier]
const CAP = RANK[a.ceiling] ?? 2
const modelFor = (want) => MODELS[Math.min(RANK[want] ?? 1, CAP)]
const EXTERNAL = a.externalEffects === 'sandbox' ? 'sandbox' : 'none'
const NO_BUILDS = a.noBuilds !== false
const UPDATE = a.update === true
const DIR = a.journeysDir || 'docs/journeys'
const where = a.repo ? `the checkout at ${a.repo}` : 'the working directory'
const PRINCIPLES = a.principles ? `The project UI principles are at ${a.principles}; apply them under heuristic 12.` : 'No project UI principles were given; use heuristic 12 only against the UI design guidance in the journey.'
const HEURISTICS = '1 visibility of system status; 2 match with the real world; 3 user control and freedom; 4 consistency and standards; 5 error prevention; 6 recognition over recall; 7 flexibility and efficiency; 8 minimal design; 9 error recovery; 10 help where needed; 11 accessibility (keyboard, names, announcements, contrast, focus in every theme and variant); 12 project principles'
const RULES = 'Do not push, merge, tag, publish, commit or edit files unless your stage says so. Use only the assigned test accounts, by name; never enter a real credential, token or personal data. Never use the lease break command or message other sessions.'
const SEVERITIES = ['none', 'blocker', 'major', 'minor', 'polish']
const VERDICTS = ['pass', 'friction', 'fail', 'blocked', 'unverified']

const SELECT = {
  type: 'object',
  properties: { journeys: { type: 'array', items: { type: 'object', properties: { id: { type: 'string' }, path: { type: 'string' } }, required: ['id', 'path'] } } },
  required: ['journeys'],
}
const STEP = {
  type: 'object',
  properties: {
    n: { type: 'number' },
    verdict: { type: 'string', enum: VERDICTS },
    observation: { type: 'string' },
    evidence: { type: 'string', description: 'screenshot path, accessibility-tree excerpt, console or network line, or terminal capture' },
    heuristic: { type: 'string', description: 'heuristic number 1 to 12, or none' },
    severity: { type: 'string', enum: SEVERITIES },
    externalEffect: { type: 'boolean' },
    staleJourney: { type: 'boolean', description: 'true when the journey text disagrees with the UI as it should be' },
  },
  required: ['n', 'verdict', 'observation', 'evidence', 'heuristic', 'severity', 'externalEffect', 'staleJourney'],
}
const WALK = {
  type: 'object',
  properties: {
    journeys: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          id: { type: 'string' },
          steps: { type: 'array', items: STEP },
          variantsCovered: { type: 'array', items: { type: 'string' } },
          variantsNotCovered: { type: 'array', items: { type: 'string' } },
        },
        required: ['id', 'steps', 'variantsCovered', 'variantsNotCovered'],
      },
    },
  },
  required: ['journeys'],
}
const VERIFY = {
  type: 'object',
  properties: {
    steps: {
      type: 'array',
      items: { type: 'object', properties: { n: { type: 'number' }, verdict: { type: 'string', enum: VERDICTS }, reason: { type: 'string' } }, required: ['n', 'verdict', 'reason'] },
    },
  },
  required: ['steps'],
}
const EDIT = {
  type: 'object',
  properties: { path: { type: 'string' }, summary: { type: 'string' }, edited: { type: 'boolean' } },
  required: ['path', 'summary', 'edited'],
}

const unverified = []
const resultOf = (steps) => {
  const v = steps.map((s) => s.verdict)
  if (!steps.length) return 'unverified'
  if (v.includes('fail')) return 'fail'
  if (v.includes('blocked')) return 'blocked'
  if (v.includes('unverified') || v.includes('disputed')) return 'unverified'
  if (v.includes('friction')) return 'friction'
  return 'pass'
}
const flagged = (steps) => steps.filter((s) => s.verdict === 'fail' || s.verdict === 'friction')

// Stage 1: select. Journeys given in args skip the explorer, so tier 1 stays within two agents.
phase('Select')
let list = []
if (Array.isArray(a.journeys) && a.journeys.length) {
  list = a.journeys.map((j) => ({ id: String(j), path: String(j) }))
} else {
  const sel = await agent(
    `Read-only. Find the user journeys under ${DIR} in ${where} (one file per journey; the index is in ${DIR}/README.md). ${a.diff ? `The change is the git range ${a.diff}: map each changed screen, component, route or flow to the journeys that use it, and include the journeys that share those screens.` : 'No diff was given: list every journey in the index, for a full UX review.'} Return each journey id and its file path. Run nothing and edit nothing. ${RULES}`,
    { label: 'select', phase: 'Select', schema: SELECT, agentType: 'doctrine:explorer', model: modelFor('economy'), effort: 'low' }
  )
  if (sel) list = sel.journeys || []
  else unverified.push('the journey explorer failed: no journey was selected')
}
log(`${list.length} journey(s) -> tier ${TIER}, ${TIER <= 1 ? 'one navigator for all' : 'one navigator per journey'}`)

// Stage 2: walk. One navigator per group, run one after another so the groups share one app instance.
phase('Walk')
const walked = new Map()
const variantsText = Array.isArray(a.variants) && a.variants.length ? a.variants.join('; ') : 'the variants each journey file lists (viewport, theme, text scale)'
const accountsText = Array.isArray(a.accounts) && a.accounts.length ? `Assigned test accounts (by name only): ${a.accounts.join(', ')}.` : 'No test account was assigned: a step that needs a signed-in account is blocked.'
const effectsText = EXTERNAL === 'sandbox'
  ? 'Run a step with an external effect only inside the sandbox the assigned accounts name.'
  : 'Do not perform any step with an external effect (sending, purchasing, publishing, changing shared records): give it verdict unverified and externalEffect true.'
const walkPrompt = (group, label) => `Walk these user journeys in the running app, one step at a time, by the real input (click, key, tap), never by calling internal APIs. Read each journey file first; it is under ${DIR} in ${where}. Journeys: ${group.map((j) => `${j.id} (${j.path})`).join('; ')}.
Target: ${a.target}. Revision under test: ${a.revision}. ${NO_BUILDS ? 'Do not build the app: start it only with the command the target names, and only if it is not already answering.' : 'You may build the app with cheap focused commands.'} ${PRINCIPLES}
Cover these variants for each journey: ${variantsText}. Report the variants you covered and the ones you did not.
${accountsText} ${effectsText}
The app instance is shared with the journeys that run after yours: leave it running, and reset state only when the journey says to.
Lease: before you start or use the app, call hardware_lock with action "acquire" for cpu and ram (gpu and vram only if the app needs them), reason "walk-journeys ${label}". If it is refused or queued, do other ready work only, retry only when told, and return the journeys as unverified with the holder named. Release the lease before you return.
For each step give: verdict (pass; friction, meaning it works but a heuristic is violated; fail, meaning the expected visible result does not occur; blocked, meaning an earlier step or tool prevented it; unverified); observation in one line; evidence locator; heuristic (a number from the list, or none); severity (blocker, major, minor, polish, or none); externalEffect; staleJourney (true when the journey text disagrees with the UI as it should be).
Heuristics: ${HEURISTICS}.
Do not accept a click or a screenshot alone as a result. ${RULES}`

const adopt = (j, got) => {
  const found = (got?.journeys || []).find((x) => x.id === j.id)
  if (!found) {
    unverified.push(`${j.id}: the navigator returned no result for this journey`)
    walked.set(j.id, { id: j.id, path: j.path, result: 'unverified', steps: [], variantsCovered: [], variantsNotCovered: [] })
    return
  }
  const steps = (found.steps || []).map((s) => {
    let verdict = s.verdict
    if (s.externalEffect && EXTERNAL === 'none') {
      verdict = 'unverified'
      unverified.push(`${j.id} step ${s.n}: external effect not run (externalEffects is none)`)
    }
    return { n: s.n, verdict, observation: s.observation, evidence: s.evidence, heuristic: s.heuristic, severity: s.severity, staleJourney: s.staleJourney }
  })
  walked.set(j.id, { id: j.id, path: j.path, result: resultOf(steps), steps, variantsCovered: found.variantsCovered || [], variantsNotCovered: found.variantsNotCovered || [] })
}

if (!list.length) unverified.push('no journey was selected: nothing was walked')
const groups = TIER <= 1 ? (list.length ? [{ label: 'walk:all', list }] : []) : list.map((j) => ({ label: `walk:${j.id}`, list: [j] }))
for (const g of groups) {
  const got = await agent(walkPrompt(g.list, g.label), { label: g.label, phase: 'Walk', schema: WALK, agentType: 'doctrine:navigator', model: modelFor('specialist'), effort: 'medium' })
  if (!got) for (const j of g.list) unverified.push(`${j.id}: the navigator failed`)
  for (const j of g.list) adopt(j, got)
}

// Stage 3: verify. Only failing and friction steps are judged again; a pass step spawns nothing.
phase('Verify')
const need = [...walked.values()].filter((j) => flagged(j.steps).length)
if (need.length && TIER <= 1) unverified.push(`tier 1: the fail and friction steps of ${need.map((j) => j.id).join(', ')} were not verified`)
if (need.length && TIER >= 2) {
  const sides = TIER >= 3 ? ['a', 'b'] : ['a']
  const calls = []
  for (const j of need) for (const side of sides) calls.push({ j, side })
  const outs = await parallel(calls.map((c) => () => agent(
    `Read-only critic on the walk of journey ${c.j.id} (${c.j.path}) at revision ${a.revision}. ${c.side === 'b' ? 'Refute the walker: assume each step below was misjudged, look for evidence that it passed or was worse, and confirm a verdict only with evidence.' : 'Re-read the evidence for each step below and decide whether the walker judged it right.'} Steps, with the walker's verdict, observation, evidence and heuristic: ${JSON.stringify(flagged(c.j.steps).map((s) => ({ n: s.n, verdict: s.verdict, observation: s.observation, evidence: s.evidence, heuristic: s.heuristic })))}. Heuristics: ${HEURISTICS}. ${PRINCIPLES} Give each step a verdict (pass, friction, fail, blocked or unverified) and a reason. Do not walk the app again and do not start or stop it; judge the recorded evidence. ${RULES}`,
    { label: `verify:${c.j.id}:${c.side}`, phase: 'Verify', schema: VERIFY, agentType: 'doctrine:critic', model: modelFor('specialist'), effort: 'medium' }
  )))
  calls.forEach((c, i) => { c.out = outs[i] })
  for (const j of need) {
    const mine = calls.filter((c) => c.j === j)
    for (const s of flagged(j.steps)) {
      const got = mine.map((c) => c.out?.steps?.find((x) => x.n === s.n))
      if (got.some((g) => !g)) {
        unverified.push(`${j.id} step ${s.n}: verification did not run`)
        continue
      }
      const seen = got.map((g) => g.verdict)
      s.verdict = seen.every((v) => v === seen[0]) ? seen[0] : 'disputed'
    }
    j.result = resultOf(j.steps)
  }
}

// Findings: every step still failing, in friction, or disputed.
const findings = []
for (const j of walked.values()) {
  for (const s of j.steps) {
    if (s.verdict === 'fail' || s.verdict === 'friction' || s.verdict === 'disputed') {
      findings.push({ id: `${j.id}#${s.n}`, journey: j.id, step: s.n, heuristic: s.heuristic || 'none', severity: s.severity || 'none', evidence: s.evidence })
    }
  }
}

// Stage 4: update. Only with update: true, and only at tier 2 or more, so tier 1 stays within two agents.
const journeyEdits = []
if (UPDATE && TIER >= 2) {
  phase('Update')
  const stale = [...walked.values()].filter((j) => j.steps.some((s) => s.staleJourney))
  const edits = await parallel(stale.map((j) => () => agent(
    `Edit only the journey file ${j.path} in ${where}, and only the steps and expected results that the walk found stale: ${JSON.stringify(j.steps.filter((s) => s.staleJourney).map((s) => ({ n: s.n, observation: s.observation, evidence: s.evidence })))}. Keep the persona, goal and numbered steps; add one dated "What changed" line that says what moved and why. Do not change the UI, commit, push or edit any other file. Return the path, a one-line summary, and edited true only when the file changed.`,
    { label: `update:${j.id}`, phase: 'Update', schema: EDIT, agentType: 'doctrine:documenter', model: modelFor('specialist'), effort: 'medium' }
  )))
  stale.forEach((j, i) => {
    const e = edits[i]
    if (!e) unverified.push(`${j.id}: the documenter failed; the journey text was not corrected`)
    else if (e.edited) journeyEdits.push({ journey: j.id, path: e.path, summary: e.summary })
  })
} else if (UPDATE) {
  unverified.push('update was not run at tier 1: stale journey text is not corrected')
}

const journeys = [...walked.values()].map((j) => ({
  id: j.id,
  result: j.result,
  steps: j.steps.map((s) => ({ n: s.n, verdict: s.verdict, observation: s.observation, evidence: s.evidence })),
  variantsCovered: j.variantsCovered,
  variantsNotCovered: j.variantsNotCovered,
}))
const verified = TIER >= 2 && unverified.length === 0 && journeys.every((j) => j.result !== 'unverified')
log(`${journeys.length} journey(s): ${findings.length} finding(s), ${unverified.length} unverified`)
return { revision: a.revision, journeys, findings, journeyEdits, unverified, verified, pushed: false }
