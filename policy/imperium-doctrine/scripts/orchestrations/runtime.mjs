// The trace harness: runs a built-in workflow script in Node against canned results (a fixture) and records every
// call it makes. The host shims are `agent`, `parallel`, `pipeline`, `phase`, `log`, `workflow`, `args` and `budget`.
// The trace is what a golden file pins: one event per agent or child-workflow call, in order. Branches of a
// `parallel` or `pipeline` barrier run concurrently, so the barrier records each branch's calls as one sequence and
// lists the sequences as a multiset, sorted by content: the order inside a branch is kept, the order between
// branches is not.
//
// Errors are values. Synchronous helpers return { ok: true, value } or { ok: false, problem }; a script that throws,
// or a fixture that breaks mid-run, becomes `error` on the run rather than an exception to the caller.
// Deviation (stated in orchestrations/README.md, "Trust boundary"): the harness runs each library script's source with
// the AsyncFunction constructor, because a trace needs the script executed in-process. In CI that source is the pull
// request's own copy, so it executes under the same read-only token as every other test code in the job; it is not
// trusted merged code. The meta literal is never run by this file's callers: contracts.mjs parses it first and refuses
// a non-literal before any script runs.
import { AsyncLocalStorage } from 'node:async_hooks'
import { createHash } from 'node:crypto'
import { valueProblems } from './schema.mjs'

const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor
const HOST = ['agent', 'parallel', 'pipeline', 'phase', 'log', 'workflow', 'args', 'budget', 'tiers']

/** The event fields, in the order every golden file writes them. */
export const EVENT_FIELDS = ['phase', 'label', 'profile', 'tier', 'isolation', 'schema', 'promptHash']

export const hash = (text, length = 16) => createHash('sha256').update(String(text)).digest('hex').slice(0, length)
const clone = (value) => (value === undefined ? undefined : structuredClone(value))
const errorText = (error) => (error instanceof Error ? error.message : String(error))
const byText = (a, b) => {
  const x = JSON.stringify(a)
  const y = JSON.stringify(b)
  return x < y ? -1 : x > y ? 1 : 0
}

/** Run a synchronous call that may throw at the edge, and return its value or its problem as a Result. */
export function tryResult(fn) {
  try {
    return { ok: true, value: fn() }
  } catch (error) {
    return { ok: false, problem: errorText(error) }
  }
}

/** Await a call that may reject, and return its value or its problem as a Result. */
export async function settle(run) {
  try {
    return { ok: true, value: await run() }
  } catch (error) {
    return { ok: false, problem: errorText(error) }
  }
}

/** The script source with its `export const meta` turned into a plain binding, so it runs as a function body. */
export function bodyOf(source) {
  if (!/^export const meta = /m.test(source)) return { ok: false, problem: 'a workflow script must begin with `export const meta = {`' }
  return { ok: true, value: source.replace(/^export const meta = /m, 'const meta = ') }
}

/**
 * Run one trusted script with optional tier bindings, call observer and dispatch callbacks (default fixture replay). Returns `result` (the script's return value, or null), `trace` (events in
 * order), `logs`, `missing` (each agent label or child workflow the script asked for that the fixture does not hold),
 * `children` (each child workflow call: its name, its input and whether it returned a value), `childEvents` (a
 * WeakSet of the trace events that are child-workflow calls) and `error` (null, or the problem that stopped the
 * script). The labels seen before a stop are kept, so a failure still names them.
 */
export async function runWorkflow({ source, args, tier, fixture = {}, tiers, dispatch, childWorkflow, observe }) {
  const trace = []
  const logs = []
  const missing = []
  const children = []
  // The events that are child-workflow calls, by identity. Classification is structural, never by label: an agent
  // call whose label merely starts with `workflow:` is still an agent.
  const childEvents = new WeakSet()
  const scope = new AsyncLocalStorage()
  const state = { phase: null }
  const agents = fixture.agents ?? {}
  const workflows = fixture.workflows ?? {}
  const sink = () => scope.getStore() ?? trace

  // Each branch of a barrier records into its own sequence, so its calls keep their order (a verifier before its
  // arbiter). The branches run concurrently, so the barrier appends the sequences sorted by content. A branch that
  // rejects does not hide its siblings: every branch settles first, the events of all of them are recorded, and only
  // then is the first rejection rethrown (so the labels and the agent count include the branches that completed).
  // A branch that throws synchronously is wrapped in an async call, so the throw becomes a rejection of that branch
  // alone: a plain `scope.run(branch, thunk)` would throw out of the map and stop the later siblings from starting.
  const barrier = async (thunks) => {
    const branches = thunks.map(() => [])
    const settled = await Promise.allSettled(thunks.map((thunk, i) => scope.run(branches[i], async () => thunk())))
    const ordered = branches.map((events) => ({ key: JSON.stringify(events), events })).sort((a, b) => byText(a.key, b.key))
    sink().push(...ordered.flatMap((branch) => branch.events))
    const failure = settled.find((outcome) => outcome.status === 'rejected')
    if (failure) throw failure.reason
    return settled.map((outcome) => outcome.value)
  }

  const agent = async (prompt, options = {}) => {
    const label = options.label ?? null
    sink().push({
      phase: options.phase ?? state.phase ?? null,
      label,
      profile: options.agentType ?? null,
      tier,
      isolation: options.isolation ?? null,
      schema: options.schema === undefined ? null : hash(JSON.stringify(options.schema), 12),
      promptHash: hash(prompt),
    })
    observe?.(options)
    if (dispatch) return dispatch(prompt, options)
    if (!Object.hasOwn(agents, label)) {
      missing.push(`agent ${label}`)
      return null
    }
    // A null entry is an agent that returned no result (it failed): the script gets null and no schema applies.
    const value = clone(agents[label])
    if (value !== null && options.schema !== undefined) {
      const problems = valueProblems(options.schema, value)
      if (problems.length) throw new Error(`fixture for ${label} breaks its schema: ${problems.join('; ')}`)
    }
    return value
  }

  const workflow = async (name, input) => {
    const key = typeof name === 'string' ? name : JSON.stringify(name)
    const event = {
      phase: state.phase,
      label: `workflow:${key}`,
      profile: null,
      tier,
      isolation: null,
      schema: null,
      promptHash: hash(JSON.stringify(input ?? null)),
    }
    childEvents.add(event)
    sink().push(event)
    const child = { name: key, input: clone(input ?? null), resolved: false }
    children.push(child)
    if (childWorkflow) {
      const value = await childWorkflow(key, child.input)
      child.resolved = true
      return value
    }
    if (!Object.hasOwn(workflows, key)) {
      missing.push(`workflow ${key}`)
      throw new Error(`workflow ${key} is not registered`)
    }
    // A null entry is a name the host does not register: the call throws, as a live host would.
    if (workflows[key] === null) throw new Error(`workflow ${key} is not registered`)
    child.resolved = true
    return clone(workflows[key])
  }

  const parallel = (items) => barrier(items.map((item) => (typeof item === 'function' ? item : async () => item)))
  const pipeline = (items, ...stages) => barrier(items.map((item) => async () => {
    let value = item
    for (const stage of stages) value = await stage(value, item)
    return value
  }))
  const phase = (title) => {
    state.phase = title
  }
  const log = (message) => {
    logs.push(String(message))
  }

  const body = bodyOf(source)
  if (!body.ok) return { result: null, trace, logs, missing, children, childEvents, error: body.problem }
  // The return value is cloned inside the settled call, so a value that cannot be cloned is the run's error (the trace
  // and the labels it reached are kept), not a throw out of runWorkflow.
  const outcome = await settle(async () => {
    const fn = new AsyncFunction(...HOST, body.value)
    return clone(await fn(agent, parallel, pipeline, phase, log, workflow, clone(args), clone(fixture.budget ?? null), tiers))
  })
  if (!outcome.ok) return { result: null, trace, logs, missing, children, childEvents, error: outcome.problem }
  return { result: outcome.value, trace, logs, missing, children, childEvents, error: null }
}
