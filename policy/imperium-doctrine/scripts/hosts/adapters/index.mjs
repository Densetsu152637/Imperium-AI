import { hookFiles } from './hooks.mjs';
// Per-host generated files (DCT-XHOST). `adapterFiles(host, contents)` returns [path, text] pairs to add to the package;
// `contents` maps the selected repository paths to their bytes. The Codex and Antigravity adapters (XH6, XH7) add their
// manifests and agent files here; the skill stubs apply to every host whose skill roots differ from `skills`.
import { antigravityFiles } from './antigravity.mjs';
import { codexFiles, tierOverrideProblems } from './codex.mjs';
import { googleTierProblems } from './google.mjs';
import { runnerFiles } from './runner.mjs';
import { skillStubs } from './skill-stubs.mjs';

const GENERATORS = { codex: codexFiles, antigravity: antigravityFiles };
const TIER_CHECKS = { codex: tierOverrideProblems, antigravity: googleTierProblems };

export function adapterFiles(host, contents, opts = {}) {
  const gen = GENERATORS[host.id];
  return [...hookFiles(host), ...runnerFiles(host, opts.root), ...skillStubs(host, contents), ...(gen ? gen(host, contents, opts) : [])];
}

/** The problems a tier override object has for `host`; hosts with no agent files take any valid object. */
export function tierProblemsFor(host, tiers) {
  return (TIER_CHECKS[host.id] ?? (() => []))(tiers);
}
