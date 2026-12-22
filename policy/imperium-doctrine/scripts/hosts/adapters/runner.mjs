import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { listFiles } from '../../check-docs/files.mjs'

const runtime = [
  /^workflows\/[a-z0-9-]+\.js$/,
  /^orchestrations\/[a-z0-9-]+\/(contract|fixture|trace\.golden)\.json$/,
  /^scripts\/workflows\/(backend|isolation|profiles|run|runner)\.mjs$/,
  /^scripts\/orchestrations\/(contracts|runtime|schema|trace)\.mjs$/,
  /^scripts\/check-docs\/(config|files|markdown|workflow-scripts)\.mjs$/,
  /^scripts\/hosts\/adapters\/(codex|google)\.mjs$/,
  /^scripts\/hosts\/lib\/(agent-text|frontmatter|links)\.mjs$/,
]

/** Supply only the runner dependency closure, host record and fixture assets to CLI-capable packs. */
export function runnerFiles(host, root) {
  if (!root || !['codex', 'antigravity'].includes(host.id)) return []
  const excluded = path => host.package.exclude.some(p => path === p || path.startsWith(p + '/'))
  return listFiles(root)
    .filter(path => path === 'hosts/' + host.id + '/host.json' || runtime.some(pattern => pattern.test(path)))
    .filter(path => !excluded(path))
    .map(path => [path, readFileSync(join(root, path))])
}
