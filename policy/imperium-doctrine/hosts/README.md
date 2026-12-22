# Host adapters index

Role: shared. Lane: core. Load when: choosing or adding a host adapter, or mapping a host-neutral term to a host control.

Doctrine text is host-neutral: it names roles, tiers and controls, not tools. Each host has one adapter document that maps those terms to what the host offers, and one registry entry (`hosts/<id>/host.json`, schema `hosts/host.schema.json`) that says what the host loads, which guards it runs as hooks and how its package is built. An adapter changes no policy, authority or priority.

## Adapter documents

Adapter documents are named here as code spans, not links, because each is packaged only for its own host (and `hosts/generic.md`, the fallback, for every host).

| Host | Adapter | Lane | Entry | Agents | Tiers | State |
| ---- | ------- | ---- | ----- | ------ | ----- | ----- |
| Google Antigravity | `hosts/antigravity.md` | antigravity | rules-file | markdown-frontmatter | inherit | unverified |
| Claude Code | `hosts/claude-code.md` | claude | plugin | markdown-frontmatter | claude-map | verified live |
| OpenAI Codex | `hosts/codex.md` | codex | agents-md | toml | inherit | unverified |
| Generic AGENTS.md host | `hosts/generic.md` | core | agents-md | none | inherit | offline only |

Imperium loads its [host entry](../IMPERIUM.md) from the IWC 1.2 manifest. It consumes the workflow checkout directly.

A host with no adapter of its own uses the generic fallback. A control that is absent from the live tool list is unavailable, whatever the adapter says.

## Host-neutral terms

| Term | Meaning | Host mapping lives in |
| ---- | ------- | --------------------- |
| Dispatch | start a leaf with a brief and read its result | the host's adapter, section on dispatch and agents |
| Fresh context | a leaf starts without root's conversation | the host's adapter, section on dispatch and agents |
| Tier | economy, specialist or frontier capability class; agents default to economy or specialist | the host's adapter, section on model and effort |
| Effort | how much reasoning a model spends | the host's adapter, section on model and effort |
| Guard | a rule enforced by the host as a hook where it has hooks, else a documented text rule | the registry `guards` map and the host's adapter |
| Worktree | a separate checkout for one writer | the host's adapter, section on worktrees |
| Cancellation | stopping a running leaf | the host's adapter, section on dispatch and agents |
| Send-message control | message a listed peer or a returned agent ID; the agent-listing control resolves listed peers | the host's adapter, section on dispatch and agents |
| Hardware lock tool | the cross-session lease on cpu, ram, gpu, vram and disks | the host's adapter, section on the hardware lock |

Where a host has no native control for a term, its adapter says so and Doctrine's text rule applies.

## Adding a host

1. Add `hosts/<id>/host.json` (validated against `hosts/host.schema.json`) and an adapter document.
2. Tag the adapter document with the host's lane on its Role line, and keep host tool names inside it and out of core text.
3. Name the adapter document here as a code span.

## Building packages

Run `node scripts/hosts/host-build.mjs --lint` to check generated Markdown and agent instructions for missing files, anchors and Claude-only controls across the non-Claude hosts. Add `--pack-dir dist/hosts/codex` to inspect a built package. This checks instructions independently of the lock hashes. Executable workflows have their own runner checks. Run `node scripts/agent-models.mjs --check --host all` to check default model selection against every registry entry.

`node scripts/hosts/host-build.mjs --build [--host <id>] [--out <dir>]` builds one package per host into `<out>/<id>` (default `dist/hosts`). A file is packaged when its lane is `core` or the host's own lane, or the host's `package.include` names it, unless `package.exclude` names it (exclude wins). For hosts that do not load a Claude plugin, a link written through the plugin-root variable becomes a relative link, and a link to a file the package does not hold becomes plain text, so no packaged link points to a missing file. Hosts whose skill root is not `skills` get one generated stub per skill that points at the real skill file. The Codex package also gets one generated custom agent per Doctrine agent (`.codex/agents/doctrine-<name>.toml`) and a `.codex-plugin/plugin.json`; its agents inherit the host's model and effort unless `--tiers <file>` names a user override file (see `hosts/codex.md`). The Antigravity package gets one generated agent file per Doctrine agent (`.agents/agents/doctrine-<name>.md`, `model: inherit` unless the same override file pins a tier to `flash` or `pro`) and a Doctrine-only index `antigravity-package.json`, not a host format (see `hosts/antigravity.md`). The generated agent files carry their links relative to their own location, like every other packaged file. Each package carries a `generated.lock` of SHA-256 hashes; `--verify <dir>` checks a package against it, or an installed target against its `.doctrine-install.json` manifest (the files the manifest lists must be present and unchanged; other files are ignored). The lock proves two things only: that the package on disk is the one that was built (no file changed, added or removed since), and, in CI, that a fresh build reproduces the same lock, which is a determinism check. It is not compared with a lock committed in the repository, so it does not prove that the package matches a reviewed copy. The Claude Code package is the lane selection copied unchanged.

The Codex, Antigravity and generic packages include the shared ledger, inbox, publication check, weekly survey, plan, changelog and usage-report commands under `scripts/`. In a shell running these commands, set `DOCTRINE_HOST` to the package ID to use `~/.doctrine` as the state directory. Set `DOCTRINE_DATA_DIR` to choose an explicit directory. An existing `CLAUDE_PLUGIN_DATA` value also overrides the default, so unset it when switching hosts unless you intend to share state.

## Installing packages

`node scripts/hosts/host-install.mjs --pack <dir> --target <dir> [--host <id>] [--overwrite] [--dry-run]` copies a built package into a local directory (a project root, or a home directory for a user-level install). A target directory that does not exist yet is created, with its missing parents, once the checks below pass. It makes no network call and installs no host program. The Claude Code package is refused, because Claude installs the plugin itself.

The installer fails closed. It first checks the package against its `generated.lock`, then checks every path before writing anything: only plain relative paths are accepted, nothing may resolve outside the target, no symlink may sit on a destination path, and every existing ancestor of a destination must be a directory, so a file where a folder should be refuses the install before the first write. A file that already exists and differs is refused unless `--overwrite` is given, and then the original is copied to `.doctrine-backup/<timestamp>` and checked before it is replaced. Files are written through a temporary file and a rename, and a `.doctrine-install.json` manifest records the host and file hashes. Where a host's documented install location is unverified, pass the target explicitly; the installer never guesses one.
