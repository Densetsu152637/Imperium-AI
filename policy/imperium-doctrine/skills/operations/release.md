# Release

Role: shared. Lane: core. Load when: versioning, tagging or publishing a package or artifact.

Apply the [operations shared rules](${CLAUDE_PLUGIN_ROOT}/skills/operations/SKILL.md#shared-rules). A leaf prepares the release and reports. Root runs a tag push or publish only after the user authorizes it (gate 5) or under [release autonomy](#release-autonomy); the [git guard](${CLAUDE_PLUGIN_ROOT}/hooks/README.md#rules) denies subagents the commands listed under its `publish` rule and does not prompt root, so root checks the authorization itself for every publish command.

<a id="release-autonomy"></a>Release autonomy: for an important feature, agents may bump a 0.x.y version (minor or patch) and root may push that release's tag without asking, reporting each such bump (version, tag, reason) to the user; this is the standing authorization for gate 5 in that case, and the other gates still apply where relevant. Version 1.0 or any later major version, a deploy, a publish to production or to a package registry, and a public launch always need the user's authorization.

Release gates, each checked and recorded before publishing:

1. The release commit is on a clean, up-to-date default branch (or the project's release branch).
2. CI is green on the exact SHA that will be tagged: the full matrix, every leg of every job, not only the standardised tests that gate integration merges ([CI merge gates](../ci-and-hardware/native-os-ci.md)).
3. Version, changelog entry and tag agree: the manifest version, the changelog heading and the planned tag name carry the same version, and version-pin tests (if any) match.
4. A dry-run publish (`npm publish --dry-run`, `cargo publish --dry-run`, `twine check`, a draft release or the ecosystem's equivalent) succeeds and lists the intended files only.
5. The user authorizes the irreversible publish, given the version, target registry and artifact list.
6. After publishing, install the released version from the registry in a clean environment and run a smoke check.
7. Record a rollback note: how to yank, deprecate or supersede the version, and what cannot be undone.

To collect the evidence for gates 1 to 4 before the publish, and gates 6 and 7 after it, run `workflow release-gates` (script: [release-gates](../../workflows/release-gates.js)); if no runner or not permitted, follow the gates above by hand. It returns one row per gate and package (`pass`, `fail` or `unverified`), is read-only, takes only dry-run commands and returns `published: false`. Gate 5 (the owner's authorization) and the tag push stay with root: the workflow never publishes, tags or pushes, and a row it returns is evidence, not authorization.

For several packages, publish in dependency order (dependencies before their dependents) and confirm each is installable before the next.

## Changelog fragments

<a id="changelog-fragments"></a>On a release train, node PRs never edit the shared `CHANGELOG-<x.y>.md`, because every node PR appending to it conflicts with every other one after each merge. Instead:

1. Each node PR adds exactly one file, `changelog.d/<node-id-slug>.md`, and nothing else to the changelog. The file starts with front matter holding one line, `section: <name>`, where the name is one of `Added`, `Changed`, `Fixed`, `Removed`, `Security` or `Docs`, followed by the entry as one markdown bullet. Use lower-case letters, digits and hyphens in the file name, and the node ID as the slug (`DCT-CHANGELOG/fragments` becomes `dct-changelog-fragments.md`).
2. The train PR, or release prep when there is no train, runs `node scripts/changelog-assemble.mjs --version <x.y.z>`. It merges the fragments into the version's section of `CHANGELOG-<x.y>.md` (appending `### <x.y.z> (unreleased)` when the heading is missing), groups entries by section in the order above and then by file name, and deletes the fragments it consumed. Commit the result with those deletions.
3. A bad fragment (no front matter, an unknown section, an empty entry, a heading line, or a file name that is not a slug) stops the assembler with exit code 1, lists every bad fragment and writes nothing. Fix the fragment in its PR and rerun. `--dry-run` prints what would be assembled.
4. Running the assembler with no fragments changes nothing, so it is safe to run again. Existing changelog entries are never rewritten. The cases that need a hand fix are a run that stopped after the changelog was written: a failed fragment deletion (exit 2, the message names the fragments still present), or an interruption (kill, crash, power loss) between the changelog rename and the last deletion, which prints nothing. To check, run `git diff CHANGELOG-<x.y>.md`: if the version section already holds the entries of fragments still in `changelog.d`, delete those fragments by hand before any rerun, because a rerun would assemble them twice.
5. A second run for the same version (fragments merged after the first assembly) appends another `#### <Section>` block under the same version heading instead of merging into the existing subsection. The result is valid markdown; merge the duplicate subsections by hand if the release notes need one heading per section.

A node PR based on `main` (not a train) also adds exactly one `changelog.d/<node-id-slug>.md` fragment and never edits `CHANGELOG-<x.y>.md`; the release prep assembles the fragments into that file.

The assembler is `node scripts/changelog-assemble.mjs --version <x.y.z> [--root <repo>] [--dry-run]`. It fills the entries in the fixed section order Added, Changed, Fixed, Removed, Security, Docs, then by file name, and exits 0 on success or no fragments, 1 on a bad fragment, 2 on a usage or I/O error. Its tests are `node --test tests/changelog`.
## Release-train prep

Run this checklist when a release train leaves. A train is the long-lived `release/<version>` branch that collects node PRs (release trains in the git publication skill). Root runs the checklist before it opens the train PR; a leaf may gather the evidence and report it. Leaving a train does not authorize a release. The version bump still needs [release autonomy](#release-autonomy) or the user's authority, and the release gates above still apply.

1. **Version.** The train leaves when its nodes justify a 0.x.y bump, or when it holds 32 node PRs, whichever comes first. Pick the version from the combined change. Record the version and the reason.
2. **Pins.** Change every file that names the version in one commit on the train branch: the manifest, plugin metadata and version-pin tests. Search for the old version to find leftovers. Each file must match the chosen version.
3. **Changelog.** Run `node scripts/changelog-assemble.mjs --version <x.y.z>` over `changelog.d` to merge the node fragments into the version's section (see [Changelog fragments](#changelog-fragments)). Then merge by hand any duplicate or overlapping fragment entries, one entry per node, each with its node ID. Keep the "(unreleased)" marker until the release commit.
4. **Bundling conflicts.** A critic reviews every conflict resolution made while bundling the nodes, before the train PR opens.
5. **Checks.** Run the cheap checks (docs, lint, typecheck) on the train branch head. The expensive suites run on the train PR under the [CI merge gates](../ci-and-hardware/native-os-ci.md). Confirm that every security-boundary node keeps its operating-system coverage on the train PR.
6. **Train PR.** Open one PR from `release/<version>` into the target branch. Its description states:
   - the version and the reason for it;
   - each node ID with its PR URL and merge commit;
   - the consolidated changelog section;
   - the validation evidence and CI links, naming any node whose CI was advisory;
   - the rollback point, which is the commit before the first train merge;
   - the release gates that are still open.
7. **Settle.** Merge the train PR only when its checks are green and the critic has converged on the merge resolutions. A failure gets a CI fix round, and the fix goes to the train branch.
