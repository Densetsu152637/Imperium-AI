import { EVENT_FIELDS } from './runtime.mjs'
export { EVENT_FIELDS, hash, tryResult, settle, bodyOf, runWorkflow } from './runtime.mjs'

/** Golden file text: one event per line, tiers in ascending order, fields in EVENT_FIELDS order. */
export function formatGolden(traces) {
  const tiers = Object.keys(traces).sort()
  const lines = ['{']
  tiers.forEach((tier, i) => {
    const events = traces[tier]
    lines.push(`  "${tier}": [`)
    events.forEach((event, j) => {
      const ordered = Object.fromEntries(EVENT_FIELDS.map((field) => [field, event[field] ?? null]))
      lines.push(`    ${JSON.stringify(ordered)}${j < events.length - 1 ? ',' : ''}`)
    })
    lines.push(`  ]${i < tiers.length - 1 ? ',' : ''}`)
  })
  lines.push('}', '')
  return lines.join('\n')
}
