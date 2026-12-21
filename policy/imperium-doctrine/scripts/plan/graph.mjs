// Graph reads over a plan: cycles, gates, the ready set and oversplit proposals. All pure; none changes a node.
import { idCompare } from './result.mjs';

/** The first dependency cycle as a list of IDs that starts and ends on the same node, or null. */
export function findCycle(nodes) {
  const color = new Map();
  const stack = [];
  const visit = (id) => {
    color.set(id, 1);
    stack.push(id);
    for (const d of [...nodes.get(id).depends].sort(idCompare)) {
      if (!nodes.has(d)) continue;
      if (color.get(d) === 1) return [...stack.slice(stack.indexOf(d)), d];
      if (!color.has(d)) {
        const c = visit(d);
        if (c) return c;
      }
    }
    stack.pop();
    color.set(id, 2);
    return null;
  };
  for (const id of [...nodes.keys()].sort(idCompare)) {
    if (color.has(id)) continue;
    const c = visit(id);
    if (c) return c;
  }
  return null;
}

/** True when an open gate names the node or its group. */
export const isGated = (plan, node) => plan.gates.some((g) => g.open && (g.nodes.includes(node.id) || g.groups.includes(node.group)));

/** Check the combined node and gate schedule, independently of the hard-edge graph. */
export function findGateCycle(nodes, gates) {
  const gateKey = (id) => `gate ${id}`;
  const schedule = new Map([...nodes].map(([id, node]) => [id, {
    depends: [...node.depends, ...gates.filter((gate) => gate.nodes.includes(id) || gate.groups.includes(node.group)).map((gate) => gateKey(gate.id))],
  }]));
  for (const gate of gates) schedule.set(gateKey(gate.id), {
    depends: [...(gate.dependsOnNodes ?? []), ...(gate.dependsOnGates ?? []).map(gateKey)],
  });
  const cycle = findCycle(schedule);
  return cycle?.some((id) => id.startsWith('gate ')) ? cycle : null;
}

/** Pending nodes whose dependencies are all done and that no open gate holds, in ID order. Unrefined items are not ready. */
export function readyNodes(plan, nodes) {
  return [...nodes.values()]
    .filter((n) => n.status === 'pending' && n.kind !== 'unrefined' && !isGated(plan, n) && n.depends.every((d) => nodes.get(d)?.status === 'done'))
    .sort((a, b) => idCompare(a.id, b.id));
}

const norm = (p) => p.replace(/[\\]/g, '/').replace(/\/+$/, '');
/** Two path lists overlap when a path in one equals, or is inside, a path in the other. */
export function pathsOverlap(a, b) {
  for (const x of a.map(norm).filter(Boolean)) {
    for (const y of b.map(norm).filter(Boolean)) {
      if (x === y || x.startsWith(`${y}/`) || y.startsWith(`${x}/`)) return true;
    }
  }
  return false;
}

export const OVERSPLIT_MAX_ITEMS = 2;

/**
 * Chains of tiny pending nodes: same group, joined by a direct dependency, overlapping paths, each with at most two
 * acceptance items, never security nodes. Returns components of two or more node IDs (each sorted), in ID order.
 * `canMerge(ids)` lets the caller drop a chain whose merge would be refused (a cycle through an outside node).
 */
export function oversplitChains(nodes, canMerge = () => true) {
  const cand = [...nodes.values()].filter((n) => n.status === 'pending' && !n.security && n.kind === 'pr' && n.acceptance.length <= OVERSPLIT_MAX_ITEMS);
  const byId = new Map(cand.map((n) => [n.id, n]));
  const parent = new Map(cand.map((n) => [n.id, n.id]));
  const find = (x) => (parent.get(x) === x ? x : (parent.set(x, find(parent.get(x))), parent.get(x)));
  for (const n of cand) {
    for (const d of n.depends) {
      const o = byId.get(d);
      if (o && o.group === n.group && pathsOverlap(n.paths, o.paths)) parent.set(find(n.id), find(o.id));
    }
  }
  const groups = new Map();
  for (const n of cand) {
    const r = find(n.id);
    if (!groups.has(r)) groups.set(r, []);
    groups.get(r).push(n.id);
  }
  return [...groups.values()]
    .filter((ids) => ids.length >= 2)
    .map((ids) => ids.sort(idCompare))
    .filter((ids) => canMerge(ids))
    .sort((a, b) => idCompare(a[0], b[0]));
}

/** The root of a chain: the member that depends on no other member (the first in ID order if several). */
export function chainRoot(nodes, ids) {
  const set = new Set(ids);
  return ids.find((id) => !nodes.get(id).depends.some((d) => set.has(d))) ?? ids[0];
}
