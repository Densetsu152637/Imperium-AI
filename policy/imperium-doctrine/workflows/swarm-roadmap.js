export const meta = {
  name: 'swarm-roadmap',
  description: 'Doctrine roadmap swarm: read the plan node table, compute the ready set, run implement-node per ready node within writer caps, re-plan as nodes finish; each implementer opens its own draft PR, nothing is marked ready or merged',
  whenToUse: 'Work a dependency-graph plan or roadmap: deliver every node that is ready now, as reviewed commits on draft PRs for root to mark ready and merge.',
  phases: [
    { title: 'Plan', detail: 'one explorer reads the node table; the ready set is computed in code' },
    { title: 'Deliver', detail: 'implement-node per ready node, a dynamic wave within the writer caps' },
  ],
}

// doctrine:tiers:begin
const TIERS = (typeof tiers !== 'undefined' && tiers) || {"economy":"haiku","specialist":"sonnet","frontier":"opus"}
// doctrine:tiers:end

/*
 * Imperium Doctrine built-in workflow: swarm-roadmap. Swarm size = the ready set: nodes that are pending, have every
 * Class: feature swarm (needs its trigger word). Nesting: composite, one child type (implement-node); never itself a child.
 * input done, are not gated and have written acceptance checks; never a blocked node. Width is capped by the writer
 * limit per repo, `maxWriters` (the agent-pool writer cap), the intensity tier and the workflow's concurrency cap;
 * builds and tests inside each node take hardware lock leases. As a node converges the ready set is recomputed (a
 * dynamic wave, not one blast). A dependency counts as done only when merged, unless `stack` lets a dependent start
 * on the branch of a single converged input. Each node's implementer pushes its own feature branch and opens a draft PR (see implement-node); root marks ready, runs Auto-fix and merges.
 *
 * args (object; a string is read as the plan path):
 *   plan        string     absolute path of the plan document with the node table (optional when `nodes` is given)
 *   nodes       [{ id, title, repo, root, status, deps, gated, acceptance, brief }]   optional: skip the Plan read
 *   repoKeys    { name: stable owner/repository identifier }   optional map for writer-cap enforcement
 *   repos       { name: absolute checkout path }    optional map from the table's repo names to checkouts
 *   writers     { name: n, default: n }             optional writers per repo (Doctrine default 1 each; the owner may set more)
 *   maxWriters  number     optional writers at once across repos (Doctrine pool default 4)
 *   tier        number     optional intensity 1-3 (default 2): tier 1 delivers 1 node in at most 3 agents; tier 3 gives each node 5 critic rounds
 *   only        [string]   optional node ids to restrict dispatch to (the whole table still decides readiness)
 *   stack       boolean    optional: start a dependent on its single converged input's branch (default false)
 *   handoffOnly boolean    optional prepare each node for root to bind its PR workers
 *   assignments { ... }    optional per-node root records with owners and completion
 *   noBuilds    boolean    optional: the machine is CPU-bound; nodes skip builds and rely on CI
 *   model       string     optional model for each node's implementer, fixer and documenter, passed to implement-node
 *                          (default "economy" there: an omitted model would inherit root's)
 *   criticModel string     optional model for each node's critic (default "economy"; raise it for security nodes)
 *   base        string     optional base ref (default "origin/main")
 *   implementNode string | { scriptPath }   optional child workflow (default: name 'doctrine:implement-node', then
 *                          'implement-node'; that name resolution is untested on a live host)
 *
 * returns {
 *   size: { ready, dispatched, cap }, delivered: [implement-node result], failed: [id],
 *   readyAfterMerge: [id], blocked: [{ id, reason }], skippedByCap: [id],
 *   error: string (set only on the early return when the plan read failed),
 * }
 */

const a = typeof args === 'string' ? { plan: args } : (args || {})
const TIER = a.tier || 2
const base = a.base || 'origin/main'
const writers = a.writers || {}
const capFor = (repo) => writers[repo] ?? writers.default ?? 1
const maxWriters = a.maxWriters || 4
const totalCap = TIER <= 1 ? 1 : Infinity

const NODES = {
  type: 'object',
  properties: {
    nodes: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          id: { type: 'string' }, title: { type: 'string' }, repo: { type: 'string' },
          status: { type: 'string', enum: ['done', 'in-progress', 'pending', 'blocked'] },
          deps: { type: 'array', items: { type: 'string' } }, gated: { type: 'boolean' }, gate: { type: 'string' },
          acceptance: { type: 'array', items: { type: 'string' } }, brief: { type: 'string' },
        },
        required: ['id', 'title', 'repo', 'status', 'deps', 'gated', 'gate', 'acceptance', 'brief'],
      },
    },
  },
  required: ['nodes'],
}

phase('Plan')
let nodes = a.nodes
if (!nodes) {
  const read = await agent(
    `Read the plan document ${a.plan} (read-only; edit, commit and push nothing) and return every node of its node table: id, title, repo, status (done = merged; in-progress = has an owner, branch or open PR; pending = not started; blocked = marked blocked), its dependency ids, whether it is gated (needs an owner decision, review or external event first) with the gate, its boolean acceptance checks exactly as written (empty if none are written), and a brief: goal, scope and owned paths from the node's row and body.`,
    { label: 'plan', phase: 'Plan', schema: NODES, agentType: 'doctrine:explorer', model: TIERS.economy }
  )
  if (!read) return { size: { ready: 0, dispatched: 0, cap: 0 }, delivered: [], failed: [], readyAfterMerge: [], blocked: [], skippedByCap: [], error: 'plan read failed' }
  nodes = read.nodes
}

const byId = Object.fromEntries(nodes.map((n) => [n.id, n]))
const state = Object.fromEntries(nodes.map((n) => [n.id, n.status]))
const branches = {}
const blockReason = (n) => {
  if (n.gated) return `gated: ${n.gate || 'decision pending'}`
  if (!n.acceptance.length) return 'no acceptance checks written'
  const missing = n.deps.filter((d) => !byId[d])
  if (missing.length) return `unknown deps ${missing.join(', ')}`
  return null
}
// Ready: pending, not gated, acceptance written, every input done (or, with stack, at most one converged-in-run input).
const readyBase = (n) => {
  if (state[n.id] !== 'pending' || blockReason(n) || (a.only && !a.only.includes(n.id))) return null
  const open = n.deps.filter((d) => state[d] !== 'done')
  if (!open.length) return base
  if (a.stack && open.length === 1 && state[open[0]] === 'converged') return branches[open[0]]
  return null
}

const blocked = nodes.filter((n) => n.status === 'pending' && blockReason(n)).map((n) => ({ id: n.id, reason: blockReason(n) }))
const initial = nodes.filter((n) => readyBase(n))
const repos = [...new Set(initial.map((n) => n.repo))]
const cap = Math.min(totalCap, maxWriters, repos.reduce((s, r) => s + Math.min(capFor(r), initial.filter((n) => n.repo === r).length), 0))
log(`tier ${TIER}: ${initial.length} ready node(s) across ${repos.length} repo(s) -> up to ${cap} concurrent implement-node run(s); ${blocked.length} blocked, ${nodes.filter((n) => n.status === 'pending' && !blockReason(n) && !readyBase(n)).length} waiting on inputs`)

// Tier 1 caps the whole run at 3 agents: the plan read (when no `nodes` were given) counts against implement-node's
// agent budget.
const planAgents = a.nodes ? 0 : 1
// The child workflow's registered name is unverified on a live host: `doctrine:implement-node` is tried first, then
// the bare name only on a name-resolution error (logged). `implementNode` (a name or { scriptPath }) overrides both.
const runNode = async (n, from) => {
  const assignment = a.assignments?.[n.id]
  const input = {
    id: n.id, brief: n.brief, acceptance: n.acceptance, base: from,
    ...(a.handoffOnly ? { handoffOnly: true } : {}),
    ...(assignment?.owners ? { owners: assignment.owners } : {}),
    ...(assignment?.completion ? { completion: assignment.completion } : {}),
    branch: `node/${n.id.toLowerCase().replace(/[^a-z0-9]+/g, '-')}`,
    ...(a.repoKeys?.[n.repo] ? { repoKey: a.repoKeys[n.repo] } : {}),
    ...(a.repos?.[n.repo] ? { repo: a.repos[n.repo] } : n.root ? { repo: n.root } : {}),
    noBuilds: !!a.noBuilds, tier: TIER,
    ...(a.model ? { model: a.model } : {}), ...(a.criticModel ? { criticModel: a.criticModel } : {}),
    ...(TIER <= 1 ? { agentBudget: 3 - planAgents } : {}),
  }
  if (a.implementNode) return workflow(a.implementNode, input)
  try { return await workflow('doctrine:implement-node', input) } catch (e) {
    if (!/^(?:unknown workflow\b|workflow not found\b|workflow .+ is not registered$)/i.test(e?.message || '')) throw e
    log(`workflow('doctrine:implement-node') failed (${e?.message || e}); trying 'implement-node'`)
    return workflow('implement-node', input)
  }
}

phase('Deliver')
const running = new Map()
const delivered = []
const failed = []
const skippedByCap = []
let dispatched = 0
const busy = (repo) => [...running.values()].filter((r) => r.repo === repo).length
for (;;) {
  for (const n of nodes) {
    const from = readyBase(n)
    if (!from || running.has(n.id)) continue
    if (dispatched >= totalCap) { if (!skippedByCap.includes(n.id)) skippedByCap.push(n.id); continue }
    if (busy(n.repo) >= capFor(n.repo) || running.size >= maxWriters) continue
    state[n.id] = 'running'
    dispatched++
    log(`dispatch ${n.id} (${n.repo}) from ${from}`)
    running.set(n.id, { repo: n.repo, p: runNode(n, from).then((r) => ({ id: n.id, r }), (e) => ({ id: n.id, r: null, e })) })
  }
  if (!running.size) break
  const { id, r, e } = await Promise.race([...running.values()].map((x) => x.p))
  running.delete(id)
  if (r?.handoff && r.status !== 'converged') {
    state[id] = r.status
    delivered.push(r)
    log(`${id}: PR work remains with root; its dependents stay blocked`)
  } else if (r && r.status === 'converged') { state[id] = 'converged'; branches[id] = r.branch; delivered.push(r) } else {
    state[id] = 'failed'
    failed.push(id)
    if (r) delivered.push(r)
    log(`${id}: ${r ? r.status : `error ${e?.message || 'unknown'}`}; its dependents stay blocked`)
  }
}
if (skippedByCap.length) log(`Ready but not started (tier ${TIER} cap ${totalCap}): ${skippedByCap.join(', ')}`)

const readyAfterMerge = nodes.filter((n) => state[n.id] === 'pending' && !blockReason(n) && n.deps.every((d) => ['done', 'converged'].includes(state[d]))).map((n) => n.id)
if (readyAfterMerge.length) log(`Ready once root merges the converged inputs: ${readyAfterMerge.join(', ')}`)
return { size: { ready: initial.length, dispatched, cap }, delivered, failed, readyAfterMerge, blocked, skippedByCap }
