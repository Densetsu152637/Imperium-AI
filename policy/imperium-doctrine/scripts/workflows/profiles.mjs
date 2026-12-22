import { readFile } from 'node:fs/promises'
import { join } from 'node:path'
import { homedir } from 'node:os'
import { frontmatterObject } from '../hosts/lib/frontmatter.mjs'
import { TIER_NAMES, agentBody } from '../hosts/lib/agent-text.mjs'
import { tierOverrideProblems } from '../hosts/adapters/codex.mjs'
import { googleTierProblems } from '../hosts/adapters/google.mjs'

/** Resolve a registered host and optional user override. Keep tier identities distinct when models coincide. */
export async function settings(root, host, file) {
  if (!/^[a-z][a-z0-9-]*$/.test(host)) throw new Error('Invalid host')
  const registry = JSON.parse(await readFile(join(root, 'hosts', host, 'host.json'), 'utf8'))
  if (registry.id !== host) throw new Error('Unknown host')
  const path = file ?? join(homedir(), '.config', 'doctrine', 'tiers.json')
  const text = await readFile(path, 'utf8').catch(error => {
    if (!file && error.code === 'ENOENT') return '{}'
    throw error
  })
  const overrides = JSON.parse(text)
  const validate = host === 'antigravity' ? googleTierProblems : tierOverrideProblems
  const problems = validate(overrides)
  if (!overrides || problems.length) throw new Error('Invalid tier file ' + problems.join(', '))
  const choices = Object.fromEntries(TIER_NAMES.map(tier => [tier, {
    model: registry.tiers.map?.[tier] ?? 'inherit', ...overrides[tier],
  }]))
  const tiers = Object.fromEntries(TIER_NAMES.map(tier => [tier, tier]))
  return { root, tiers, choices }
}

/** Bind a workflow call to a leaf profile. Invalid agent names, tiers and model identifiers fail before spawn. */
export async function request(config, brief, options) {
  const name = /^doctrine:([a-z][a-z0-9-]*)$/.exec(options.agentType)?.[1]
  if (!name) throw new Error('Invalid agent profile')
  const profile = await readFile(join(config.root, 'agents', name + '.md'), 'utf8')
  const tier = options.model ?? frontmatterObject(profile).tier
  const choice = Object.hasOwn(config.choices, tier) && config.choices[tier]
  if (!choice) throw new Error('Unknown tier ' + tier)
  if (!/^[a-zA-Z0-9][a-zA-Z0-9._:/-]*$/.test(choice.model)) throw new Error('Invalid model id')
  const prompt = [
    'Act as a leaf in the Doctrine installation at ' + config.root + '. Resolve profile links from agents/' + name + '.md.',
    agentBody(profile), brief, 'Return only JSON matching ' + JSON.stringify(options.schema),
  ].join('\n\n')
  return { prompt, schema: options.schema, tier, model: choice.model, effort: choice.effort ?? options.effort }
}
