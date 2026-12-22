# CI merge gates and OS-native CI

Role: shared. Lane: core. Load when: deciding which CI checks must be green to merge or release, or how root catches a failure after a merge, in a project with an integration branch or CI that builds, tests or packages an application once per operating system.

Slow jobs (native builds per operating system, bundles, browsers) multiply CI cost, and one slow or unavailable runner (often macOS) can hold every PR. The rule is: only the standardised tests gate a merge into the integration branch; every other job runs after the merge as information, and the post-merge catch below makes sure its failures are still found and fixed. A project's own branch protection or explicit user instruction wins where it is stricter, and a project may override these defaults in its own instructions (the post-merge catch stays on unless the project turns it off).

## Terms

- **Standardised tests:** the unit and integration test suites (for example a Rust or web unit-test run) plus lint and format checks, on one OS, normally a hosted Linux runner. Where a project names its required checks, those are the standardised tests.
- **Post-merge jobs:** every other job: bundles and release builds, end-to-end browser runs, resource-limit jobs, and the legs on the other operating systems.
- **Integration branch:** the branch feature PRs merge into before a release (for example `experimental` or `develop`). A project without one treats its default branch as the integration branch for PRs and as the release branch for releases.
- **Release branch:** the branch releases are cut and tagged from (for example `main`).

## Required checks per merge kind

| Merge kind | Must be green on the exact head being merged |
| ---------- | -------------------------------------------- |
| PR into the integration branch | The standardised tests (one OS) |
| Node PR into a release train branch, security-boundary PRs included | The cheap checks only (lint, format, typecheck, docs checks). The train PR takes the row for its own target |
| PR that changes a security boundary, straight into the integration branch or `main`, or a release train PR carrying one | The standardised tests on both Windows and Linux, and a hand-merge (root merges it, never a merge train or host auto-merge) |
| Integration branch into the release branch, and every release tag | The full matrix: every leg of every job, macOS included |

- A security-boundary node PR into a release train runs only the cheap checks. It still gets an attack-first review by a strong critic and a hand-merge once that review has converged; its two-OS tests run on the train PR, which is hand-merged too, as the release trains rule in git publication sets out.
- Post-merge jobs never block a merge into the integration branch, whether red, unavailable or not yet run. They run on the integration branch after the merge and are caught under [post-merge catch](#post-merge-catch). Record which checks counted.
- Leg outcomes: a leg is **red** when its job ran and finished failing; it is **unavailable** when it was cancelled, timed out waiting for a runner, found no runner, or was skipped by configuration. Unavailable is not red. For release merges and tags a red leg blocks and an unavailable one needs a rerun.
- Merge trains and gate jobs: a train or aggregate gate that waits for every check run on its head would wait for post-merge jobs too. Configure it to count only the required checks (the standardised tests) for integration merges; where its script cannot yet do that, the full wait stands and changing the script is a follow-up.
- A post-merge job a PR skipped is not waived: a defect it finds is fixed before the integration branch merges into the release branch.
- Security boundaries include authentication and authorization, permission and approval checks, sandboxing, guards and deny rules, secret handling, update and signing paths, and input validation at trust boundaries. When in doubt, treat the change as one.
- Security fallback: when one OS's runners cannot run the tests for a recorded cause outside the revision (outage, queue timeout, quota), the PR may merge with the other OS green plus a local run of the unavailable OS's tests on the exact revision. Record the revision, the unavailable OS, the cause and each local result in the PR, and report that the leg is unverified on hosted CI. The full-matrix gate before a release still needs that OS green.
- Release gates (CI green on the exact SHA that is tagged) are in [release](../operations/release.md).

## Post-merge catch

<a id="post-merge-catch"></a>Mandatory by default, because merging on the standardised tests alone relies on the post-merge jobs being watched. Root watches every build and post-merge run on the integration branch, and every release-branch run, until each run for a merged change has finished; the watch does not end at the merge. A scheduled or push-triggered run counts as watched only when root reads its result.

On a failure caused by a merged change, in the same turn root:

1. Opens a fix-forward task for it (a CI fix round (`doctrine:review-gates`)), or reverts the change when the failure blocks other work or a fix cannot land soon.
2. Records the failure: the run, the culprit change, the cause and the fix or revert task.
3. Merges no further PR that touches the failing area until the integration branch is green there again. PRs elsewhere may continue.

A failure with no clear culprit (a flake, infrastructure, an unavailable runner) is recorded and rerun, not fixed forward. When the integration branch cannot be watched (no runs, no access to results), the standardised-tests-only rule does not apply: gate merges on the full matrix until it can be.
