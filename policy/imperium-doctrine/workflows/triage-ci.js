export const meta = {
  name: 'triage-ci',
  description: 'Doctrine CI triage: classify each failing check as flake, infra or real with a refuting second opinion, group shared causes and propose fix routing; reruns, pushes and merges nothing',
  whenToUse: 'Red CI on a PR or main with several failing jobs: separate flakes and runner trouble from real failures before dispatching fixes.',
  phases: [
    { title: 'Classify', detail: 'one debugger per failing check reads its log and classifies it' },
    { title: 'Verify', detail: 'a refuting critic per classification; disagreement becomes unknown' },
    { title: 'Route', detail: 'group checks by cause and propose one route per group' },
  ],
}

// doctrine:tiers:begin
const TIERS = (typeof tiers !== 'undefined' && tiers) || {"economy":"haiku","specialist":"sonnet","frontier":"opus"}
// doctrine:tiers:end

/*
 * Imperium Doctrine built-in workflow: triage-ci. Class: procedure. Nesting: none (no child workflows).
 * Read-only: it never reruns jobs, pushes, comments or merges; root
 * acts on the proposed routes. Swarm size: one debugger and one verifier per failing check,
 * plus one router; tier 1 is one debugger for everything. Classification stays per check (triage comes first); on a
 * release-train PR the real routes merge into one implementer brief, so one fix round covers the whole train.
 *
 * args (object; an array is read as `checks`):
 *   checks      [{ name, os?, log?, logPath?, url? }]   failing checks with the log text, a saved log file or a run URL
 *   repo        string     optional absolute checkout path at the failing commit
 *   pr          string     optional PR number or URL (context only)
 *   register    string     optional path of the project's flake register or failure-signature register
 *   tier        number     optional intensity 1-3 (default 2): tier 1 is 1 agent (classify and route, unverified)
 *
 * returns {
 *   checks: [{ name, os, class: 'flake' | 'infra' | 'real' | 'unknown', confidence, cause, signature, evidence, disputed }],
 *   groups: [{ signature, class, checks: [name], route: { action, profile, brief, test } }],
 *   failed: [name],
 * }
 */

// Model per stage at the minimum capable tier (Doctrine minimum-capable rule): ECON (haiku) for explorers and source
// sweeps, SPEC (sonnet) for critics, debuggers, researchers, architects and innovators, FRONT (opus) only for a security
// auditor on a boundary.
const ECON = { model: TIERS.economy, effort: 'low' }
const SPEC = { model: TIERS.specialist, effort: 'medium' }
const FRONT = { model: TIERS.frontier, effort: 'high' }

const a = Array.isArray(args) ? { checks: args } : (args || {})
const TIER = a.tier || 2
const checks = a.checks || []
const where = a.repo ? ` The checkout at the failing commit is ${a.repo}.` : ''
const reg = a.register ? ` Compare with the register at ${a.register}.` : ''
const RULES = 'Read-only: do not rerun jobs, push, comment, merge or edit files. Do not run builds or test suites; read logs and code.'
const CLASSES = ['flake', 'infra', 'real', 'unknown']

const CLASS = {
  type: 'object',
  properties: { class: { type: 'string', enum: CLASSES }, confidence: { type: 'string', enum: ['high', 'medium', 'low'] }, cause: { type: 'string' }, signature: { type: 'string' }, evidence: { type: 'string' } },
  required: ['class', 'confidence', 'cause', 'signature', 'evidence'],
}
const VERDICT = {
  type: 'object',
  properties: { agree: { type: 'boolean' }, class: { type: 'string', enum: CLASSES }, reason: { type: 'string' } },
  required: ['agree', 'class', 'reason'],
}
const ROUTES = {
  type: 'object',
  properties: {
    groups: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          signature: { type: 'string' },
          class: { type: 'string', enum: CLASSES },
          checks: { type: 'array', items: { type: 'string' } },
          route: { type: 'object', properties: { action: { type: 'string' }, profile: { type: 'string' }, brief: { type: 'string' }, test: { type: 'string' } }, required: ['action', 'profile', 'brief', 'test'] },
        },
        required: ['signature', 'class', 'checks', 'route'],
      },
    },
  },
  required: ['groups'],
}

const logOf = (c) => (c.log ? `Log excerpt:\n${c.log.slice(-12000)}` : c.logPath ? `Read the saved log at ${c.logPath} (tail and error matches first).` : c.url ? `Fetch the job log from ${c.url} (tail and error matches first).` : 'No log was given: classify unknown.')

// Tier 1 ("cook"): 1 agent in total. One debugger classifies every check and proposes the routes; no verifier.
if (TIER <= 1) {
  log(`tier 1: ${checks.length} failing checks -> 1 debugger (classify and route, unverified)`)
  phase('Classify')
  const ALL = {
    type: 'object',
    properties: {
      checks: { type: 'array', items: { type: 'object', properties: { name: { type: 'string' }, ...CLASS.properties }, required: ['name', ...CLASS.required] } },
      groups: ROUTES.properties.groups,
    },
    required: ['checks', 'groups'],
  }
  const one = await agent(
    `Triage these failing CI checks${a.pr ? ` (PR ${a.pr})` : ''}.${where}${reg} Classify each as flake (timing, ordering or a shared resource), infra (runner, network, quota, toolchain or cache), real (deterministic breakage) or unknown, with cause, an exact failure signature and evidence. Then group checks that share a cause and propose one route per group (real: a doctrine:implementer fix brief naming the test that would have caught it; flake: a register entry and a rerun proposal; infra: the runner action; unknown: a doctrine:debugger reproduction brief). If the failing PR is a release-train PR (its base is release/<version>), merge all the real groups into ONE real route: one doctrine:implementer brief for the train branch naming every real failing check and its decisive log line, so a single fix round covers the whole train. Do not act on any route. ${RULES}
${checks.map((c) => `## ${c.name}${c.os ? ` (${c.os})` : ''}\n${logOf(c)}`).join('\n\n')}`,
    { label: 'triage', phase: 'Route', schema: ALL, model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:debugger' }
  )
  const got = (one?.checks || []).map((c) => ({ os: (checks.find((x) => x.name === c.name) || {}).os || null, ...c, disputed: false }))
  return { checks: got, groups: one?.groups || [], failed: checks.filter((c) => !got.find((r) => r.name === c.name)).map((c) => c.name) }
}

log(`${checks.length} failing checks -> ${checks.length} debuggers + ${checks.length} verifiers + 1 router (tier ${TIER})`)
phase('Classify')
const results = await pipeline(
  checks,
  (c) => agent(
    `Classify the failing CI check "${c.name}"${c.os ? ` on ${c.os}` : ''}${a.pr ? ` (PR ${a.pr})` : ''}.${where}${reg}
flake: passes on rerun or depends on timing, ordering or a shared resource; infra: runner, network, quota, toolchain download or cache trouble outside the code; real: the change or the base breaks the build or a test deterministically; unknown: the evidence does not decide. Give the cause, a short exact failure signature (the decisive error line) and the evidence. ${RULES}
${logOf(c)}`,
    { label: `classify:${c.name}`, phase: 'Classify', schema: CLASS, model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:debugger' }
  ),
  async (r, c) => {
    if (!r) return null
    const v = await agent(
      `Second opinion on a CI triage. Check "${c.name}"${c.os ? ` on ${c.os}` : ''} was classified ${r.class} (${r.confidence}): ${r.cause}. Evidence: ${r.evidence}.${where}
Try to refute it: could a "flake" or "infra" failure really be a deterministic bug the change introduced, or a "real" failure be runner trouble? ${RULES}
${logOf(c)}`,
      { label: `verify:${c.name}`, phase: 'Verify', schema: VERDICT, model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:critic' }
    )
    const disputed = !!v && !v.agree && v.class !== r.class
    return { name: c.name, os: c.os || null, ...r, class: disputed ? 'unknown' : r.class, disputed, ...(disputed ? { cause: `${r.cause} | disputed: ${v.reason}` } : {}) }
  }
)
const classified = results.filter(Boolean)
const failed = checks.filter((c) => !classified.find((r) => r.name === c.name)).map((c) => c.name)
if (failed.length) log(`Checks not classified (agent failed): ${failed.join(', ')}`)

// Barrier justified: grouping by shared cause needs every classification.
phase('Route')
const routes = classified.length ? await agent(
  `Route CI failures for root. Group the classified checks that share a cause (same signature or same root cause across OSes), then propose one route per group:
- real: a fix brief for doctrine:implementer (or doctrine:debugger first when the cause is unclear) naming the files and the test that would have caught it;
- flake: a flake-register entry and a rerun proposal (do not rerun), plus a fix brief if it recurs;
- infra: the runner or service action for root (restart, quota, cache) and whether to rerun;
- unknown: a doctrine:debugger reproduction brief.
If the failing PR is a release-train PR (its base is release/<version>), merge all the real groups into ONE real route: one doctrine:implementer brief for the train branch that names every real failing check, its decisive log line and the test that would have caught it, so a single fix round covers the whole train. Keep the flake, infra and unknown routes per group.
Do not act on any route. ${RULES}
${JSON.stringify(classified, null, 1)}`,
  { label: 'route', phase: 'Route', schema: ROUTES, model: SPEC.model, effort: SPEC.effort, agentType: 'doctrine:debugger' }
) : null

return { checks: classified, groups: routes?.groups || [], failed }
