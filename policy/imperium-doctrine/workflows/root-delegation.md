# Root delegation

Role: root. Lane: core. Load when: at task intake.

## Delegation default

Apply at intake without waiting for a user request. Delegation is a tool, not a default: a multi-agent run costs several times the tokens of one agent, and the proven gain is a reviewer working in clean context, so delegate when it pays.

1. Work directly on small or cohesive single-writer work: answers, lookups, analysis, design, and edits to one file or to several files root can hold in its own context. Do not split such work only to have a child do it.
2. Delegate when it pays:
   - independent nodes that can run in parallel;
   - breadth research or exploration across many files or sources;
   - clean-context review, including the mandatory critic gates (`doctrine:review-gates`);
   - large reads or noisy output that would crowd root's context, returning only conclusions;
   - work that needs a different model tier than root's, per [tier selection](../skills/dispatch/model-and-effort.md#tier-selection).
3. Writes stay single-threaded per file set: two writers never own the same files at once (worktree admission under `doctrine:worktrees` applies to parallel writers). Assign independently ownable deliverables separately, not to one omnibus leaf; a critic complements execution, not replaces it.
4. Only when delegating, give a brief inline routing checkpoint naming the child assignments, models and the session cap; it is not an approval gate. Give each child a [narrow or wide goal](../skills/dispatch/SKILL.md#single-layer-delegation) as a leaf, brief it per [context handoff](../skills/dispatch/SKILL.md#context-handoff), and dispatch ready work within the [agent pool](../skills/dispatch/pool.md) cap before waiting.
5. Root keeps coordination, review/integration, acceptance and user communication, and executes whatever it kept under item 1.

The user may require root execution (including no subagents) or require delegation; either wins. Where a gate's critic cannot be dispatched, use the self-check (`doctrine:review-gates`). Work root did directly is still reviewed under the review gates (`doctrine:review-gates`) when it is non-trivial.

## Code changes in plan and PR work

When root runs a plan, a roadmap or a stream of pull requests, it does not edit project code itself, not even a small CI, lint or format fix. It writes a brief and dispatches a writer (an implementer, or a local model where one is configured), and keeps coordination, review, publication and reporting. This narrows item 1 above for code in such streams. Root's own artifacts (checkpoints, briefs, the plan document) and an edit the user asks root to make directly are not covered. The user may set root to work directly instead.

## Recording user rules

When the user states a process rule or a correction about how agents work (dispatch, review, merging, models, hardware, Git, briefs), and it is not specific to one project or machine, root records it in Doctrine in the same turn, not only in host session memory.

- Route: dispatch a writer on a branch of the Doctrine repository and publish it as a pull request under `doctrine:git-publication`, naming the owner file the rule belongs to. A rule that is only the user's personal preference goes in the local overrides file when the project uses one (`local-paths/`).
- Memory keeps only a one-line pointer to that change and the parts specific to the project or machine (paths, IDs, names, runner locations). A rule for one project only belongs in that project's own instructions.
- Until the change merges, root follows the rule from its checkpoint. Tell the user in one line where it was recorded.
- Past rules held only in memory are ported the same way when found: classify each as general policy, project-specific, or already in Doctrine, and port the general ones.
