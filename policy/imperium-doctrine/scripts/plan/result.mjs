// Result values shared by the plan tool: { ok: true, value } or { ok: false, error }. Nothing here throws.

export const ok = (value) => ({ ok: true, value });
export const err = (error) => ({ ok: false, error });
export const usageErr = (error) => ({ ok: false, error, usage: true });

/** Run fn and wrap its value, or the message of whatever it threw, as a Result. */
export function attempt(fn) {
  try {
    return ok(fn());
  } catch (e) {
    return err(e instanceof Error ? e.message : String(e));
  }
}

/** Natural, locale-free ordering for IDs (N2 before N10); the order is the same on every host. */
export function idCompare(a, b) {
  const ta = String(a).match(/\d+|\D+/g) ?? [];
  const tb = String(b).match(/\d+|\D+/g) ?? [];
  for (let i = 0; i < Math.min(ta.length, tb.length); i++) {
    const x = ta[i];
    const y = tb[i];
    if (x === y) continue;
    if (/^\d/.test(x) && /^\d/.test(y)) {
      const d = Number(x) - Number(y);
      if (d !== 0) return d < 0 ? -1 : 1;
    }
    return x < y ? -1 : 1;
  }
  return ta.length - tb.length;
}

/** Sorted, de-duplicated copy of a list of IDs or strings. */
export const uniqSorted = (list) => [...new Set(list)].sort(idCompare);
