# Failure catalog: process and planning

Topical part of the [failure catalog](failure-catalog.md); IDs are stable and the index lives there. Entry structure: [entry template](../templates/failure-entry.md).

### FAIL-008: Folded node and commit-titled PR

```text
ID: FAIL-008; short title: folded node and commit-titled PR; status: candidate
Applies to: repositories that run one draft PR per plan node (release-train or feature-branch
  workflows), where the owner or root adds requests while a node PR is still open. Symptoms: a
  second rule or fix appears in an open node PR whose node does not cover it; a PR merges under
  a title copied from the branch's last commit (often a fix commit) rather than the node; ad hoc
  work starts with no node ID, so no branch, PR or ledger row names it.
Does not apply to / invalidation conditions: a review or CI fix for the same node's acceptance
  checks (that belongs in the node PR); a trivial direct push that the owner authorizes to skip
  the PR.
Observed symptom and impact: in the 0.16.0 release train, root drifted from one PR per node. The
  owner's review on 2026-12-21 found a second rule folded into an open node PR, PR titles taken
  from fix commits so that merged PRs misdescribed their node, and ad hoc work started with no
  node at all. Impact: the release train's history and the node table no longer matched what
  shipped, and a reviewer reading a title could not tell what the PR delivered.
Evidence: Imperium-Doctrine release/0.16.0 node PRs, read in the owner's review; observation
  date 2026-12-21.
Cause: hypothesis, from the owner's review. The process did not say that a new request during an
  open PR gets its own node, that titles come from the plan row, or that ad hoc work needs a
  node ID before dispatch; the commit subject was the nearest title source.
Failed approaches and why they did not help: relying on memory notes alone, which are not read
  by every session and do not apply to a reviewer reading the PR list.
Smallest successful correction, or proposed correction if unverified: the rule is written in
  the feature PR lifecycle ("One node, one branch, one PR") and the pull requests and merge
  rules (node PR title and body from the plan row), so both root and implementers read it from
  the owned skill. Root checks the title against the node row before marking a PR ready.
Verification procedure and actual result/revision, or unverified: unverified. The next node PRs
  on release/0.16.0 are checked for one node per PR and a node-derived title; recurrence would
  reopen this entry.
Recurrence/evidence links; last verified date; maintainer/owner: as Evidence; unverified as of
  2026-12-21; workflow maintainer.
Supersedes / superseded by: none.
```

### FAIL-009: Over-split plan nodes

```text
ID: FAIL-009; short title: over-split plan nodes; status: candidate
Applies to: repositories whose plans cut work into dependency-graph nodes, one PR per node
  (release-train or feature-branch workflows). Symptoms: a plan carries one flag, one file or one
  small edit per node (for example /8b and /9b as separate nodes); the roadmap review passes
  them; each then needs its own branch, draft PR, critic gate and merge, and the owner has to
  add an exception to the PR hygiene rule to share a PR.
Does not apply to / invalidation conditions: a node that is one large feature or a few medium
  features that a reviewer can read as one unit; sub-steps that stay a checklist inside one
  node's body.
Observed symptom and impact: the DCT-ORIGWF plan had one-flag nodes such as /8b and /9b, and the
  roadmap review did not catch them. Impact: many PRs each too small to review on its own, PR
  overhead repeated per change, and a pressure to bundle PRs by exception, which weakens the
  one-node-one-PR rule.
Evidence: Imperium-Doctrine plan DCT-ORIGWF, read in the owner's review; observation date
  2026-12-21.
Cause: hypothesis, from the owner's review. The node rule gave no sizing categories, and its
  "tiny related changes merge" wording was a hint rather than a check; the plan gate did not
  test node size, so over-split nodes passed.
Failed approaches and why they did not help: reading the plan for dependency edges only, which
  says nothing about whether a node is too small; a bundling exception for PRs, which keeps
  the over-split nodes and adds a second rule.
Smallest successful correction, or proposed correction if unverified: the node rule names three
  sizes (a minor set of related edits, a few medium features, or one large feature), requires
  small changes to be collated at planning time, and the plan gate checks sizing and flags
  over-split and over-wide nodes ([implementation planning](../skills/implementation-planning/SKILL.md#node-rule),
  [review gates](../skills/review-gates/SKILL.md)).
Verification procedure and actual result/revision, or unverified: unverified. The next plan
  gate on a plan with small changes checks that they are collated into minor-set nodes, and
  that no node holds more than one large feature.
Recurrence/evidence links; last verified date; maintainer/owner: as Evidence; unverified as of
  2026-12-21; workflow maintainer.
Supersedes / superseded by: none.
```
