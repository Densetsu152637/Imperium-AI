// Resolve the trusted plugin location inside Node so that shell quoting and variable syntax
// do not depend on the user's Windows or Unix command processor.
const launcher = (script, invoke) => `node -e "import(require('node:url').pathToFileURL(require('node:path').join(process.env.PLUGIN_ROOT,'scripts/hooks/${script}.mjs')).href).then(m=>m.${invoke})"`;

/** Build the local Codex plugin hook or an Antigravity template for explicit user installation. */
export function hookFiles(host) {
  if (!['codex', 'antigravity'].includes(host.id) || host.hooks.mode !== 'native') return [];
  const codex = host.id === 'codex';
  const command = codex ? launcher('git-guard', "runGitGuard('codex')") : 'node "<absolute-pack-path>/scripts/hooks/git-guard.mjs" --host antigravity';
  const handler = codex ? { type: 'command', command, timeout: 20 } : { command };
  const hooks = { PreToolUse: [{ matcher: host.hooks.matcher, hooks: [handler] }] };
  if (codex) {
    const edit = { type: 'command', command: launcher('owner-edit-gate', 'runOwnerEditGate()'), timeout: 10 };
    hooks.PreToolUse.push({ matcher: '^apply_patch$', hooks: [edit] });
    const matcher = '^(Bash|PowerShell|mcp__filesystem__(read_file|read_text_file|list_directory|search_files))$';
    const hint = { type: 'command', command: launcher('context-hint', "runContextHint('codex')"), timeout: 10 };
    const output = { type: 'command', command: launcher('context-output', "runContextHook('codex')"), timeout: 10 };
    hooks.PreToolUse.push({ matcher, hooks: [hint] });
    hooks.PostToolUse = [{ matcher, hooks: [output] }];
    const restore = { type: 'command', command: launcher('context-restore', "runContextRestore('codex')"), timeout: 10 };
    hooks.SessionStart = [{ matcher: '^compact$', hooks: [restore] }];
    const stop = { type: 'command', command: launcher('codex-stop', 'runResultGate()'), timeout: 20 };
    hooks.SubagentStop = [{ matcher: '^doctrine-[a-z0-9-]+$', hooks: [stop] }];
  }
  return [[codex ? 'hooks/hooks.json' : 'hooks.example.json', JSON.stringify(codex ? { hooks } : { 'doctrine-git': hooks }, null, 2) + '\n']];
}
