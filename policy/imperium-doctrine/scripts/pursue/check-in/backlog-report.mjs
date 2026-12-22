import { BACKLOG_DEFAULTS } from './backlog-runs.mjs';
import { BACKLOG_ADVICE_MAX_AGE_MS } from './backlog-shape.mjs';
import { sectionOf } from './records.mjs';

const MINUTE_MS = 60_000;
const staleAt = (at, now, maxAgeMs) => at > now || now - at > maxAgeMs;

function observedAge(runList, at, partial) {
  const ages = runList.filter(({ created }) => created !== null).map(({ created }) => at - created);
  const incomplete = partial || ages.length !== runList.length;
  return { age: ages.length ? Math.max(...ages) : null, incomplete };
}

function showAge({ age, incomplete }) {
  if (age === null) return incomplete ? 'unknown' : 'none';
  return (incomplete ? 'at least ' : '') + age / 1000 + 's';
}

function partialCountOf(queue) {
  return Boolean(queue?.limited || queue?.invalid || queue?.incomplete);
}

function describeWorkflowRuns(queue, at) {
  const workflows = new Map();
  const unattributed = queue.runs.filter(({ workflow }) => workflow === null).length;
  const incomplete = partialCountOf(queue) || unattributed !== 0;
  for (const run of queue.runs) {
    if (run.workflow === null) continue;
    const group = workflows.get(run.workflow) ?? [];
    group.push(run);
    workflows.set(run.workflow, group);
  }
  return [
    ...[...workflows].sort(([a], [b]) => a - b).map(([id, runs]) => {
      const age = observedAge(runs, at, incomplete);
      return '  Workflow ' + id + ' | queued ' + (incomplete ? 'at least ' : '') + runs.length +
        ' | oldest creation age ' + showAge(age);
    }),
    ...(unattributed ? ['  Workflow identity unknown for ' + unattributed + ' observed runs'] : []),
  ];
}

function localLine(row) {
  const { localState, local } = row;
  if (localState === 'hosted only') return 'Local plan unavailable under hosted-only session policy';
  if (localState === 'unauthorized') return 'Local plan has no explicit authorization';
  if (localState === 'unknown') return 'Local plan unknown (active environment or lock policy unavailable)';
  const locks = local.waived
    ? 'Doctrine build/test lease waived by active override'
    : local.locks.length ? 'required locks ' + local.locks.join(', ') : 'ordinary Doctrine build/test lease rules apply';
  return 'Proposal for owner review: consider a local ' + local.kind + ' check | checks ' + local.checks.join(', ') +
    ' | ' + locks +
    ' | host lock enforcement and hosted CI requirements still apply';
}

function describeAdvice(row) {
  return [
    '  Run ' + row.id + ' | queue reason ' + (row.reason ?? 'unknown'),
    ...(row.affectedOnly ? ['    Affected-only coverage reported. Full required checks still apply.'] : []),
    ...(row.coverage === 'keep OS coverage'
      ? ['    Retain all protected OS coverage' + (row.requiredOs.length ? ' including ' + row.requiredOs.join(', ') : '')]
      : []),
    ...(row.coverage === 'unknown' ? ['    CI policy unknown (active applicable owner policy unavailable)'] : []),
    ...(row.replacement === null ? [] : [
      '    Proposal for owner review: verify supersession by run ' + row.replacement + ' before considering cancellation',
    ]),
    ...(row.proposeAffectedOnly ? ['    Proposal for owner review: consider affected-only PR checks with full required coverage preserved'] : []),
    ...(row.deferMacos ? ['    Proposal for owner review: defer optional macOS checks to promotion'] : []),
    '    ' + localLine(row),
  ];
}

function showAdvice(snapshot, queued, now, maxAgeMs) {
  const advice = sectionOf(snapshot, 'backlog');
  const freshMs = Math.min(maxAgeMs, BACKLOG_ADVICE_MAX_AGE_MS);
  if (staleAt(snapshot.at, now, freshMs) || staleAt(queued.at, now, freshMs) || staleAt(advice.at, now, freshMs)) {
    return ['  Proposals unavailable (stale or future-dated evidence)'];
  }
  if (advice.reason) return ['  Proposals unavailable (' + advice.reason + '). Queue reason and coverage unknown.'];
  const { repo, rows, unmatched } = advice.value;
  const runIds = new Set(queued.value.queue?.runs.map(({ id }) => id));
  if (repo !== queued.value.repo || rows.length + unmatched !== queued.value.rows || rows.some(({ id }) => !runIds.has(id))) {
    return ['  Proposals unavailable (queue scope changed)'];
  }
  return [
    ...rows.flatMap(describeAdvice),
    ...(unmatched ? ['  Queue reason and coverage unknown for ' + unmatched + ' runs without matched facts'] : []),
  ];
}

function queueGaps(queue, rows) {
  return [
    ...(queue?.limited ? ['  Queue list reached its query limit'] : []),
    ...(queue?.incomplete ? ['  Offline queue export was marked incomplete'] : []),
    ...(queue?.invalid ? ['  Queue list contained invalid or duplicate rows'] : []),
    ...(!queue && rows > 0 ? ['  Queue run metadata unavailable in this snapshot'] : []),
    ...(queue?.runs.some(({ created }) => created === null) ? ['  Creation timestamps unavailable or invalid for some runs'] : []),
  ];
}

/** Render only saved queue observations, with unknown and stale states distinct from a clear backlog. */
export function renderBacklog(snapshot, now, maxAgeMs) {
  const queued = sectionOf(snapshot, 'queued');
  const { queued: countThreshold, minutes } = snapshot.backlogThresholds ?? BACKLOG_DEFAULTS;
  const limits = ' (over ' + countThreshold + ' runs or over ' + minutes + 'm since creation)';
  if (queued.reason) {
    return ['Workflow backlog' + limits + ' unknown (' + queued.reason + ') | queued count unknown | oldest age unknown'];
  }
  const { rows, queue } = queued.value;
  const partialCount = partialCountOf(queue);
  const partialAge = partialCount || (!queue && rows > 0);
  const age = observedAge(queue?.runs ?? [], queued.at, partialAge);
  const breached = rows > countThreshold || (age.age !== null && age.age > minutes * MINUTE_MS);
  const stale = staleAt(snapshot.at, now, maxAgeMs) || staleAt(queued.at, now, maxAgeMs);
  const summary = breached ? 'threshold exceeded at observation'
    : partialCount || age.incomplete ? 'threshold status unknown' : 'below or at thresholds at observation';
  const count = partialCount && rows === 0 ? 'unknown' : (partialCount ? 'at least ' : '') + rows;
  return [
    'Workflow backlog' + limits + ' | ' + (stale ? 'stale evidence | ' : '') + summary,
    '  ' + queued.value.repo + ' | queued ' + count + ' | oldest creation age ' + showAge(age),
    ...queueGaps(queue, rows),
    ...(queue ? describeWorkflowRuns(queue, queued.at) : []),
    ...(breached ? showAdvice(snapshot, queued, now, maxAgeMs) : []),
  ];
}
