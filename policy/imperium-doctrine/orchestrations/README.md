# Orchestrations

Host-neutral contracts and golden traces for the built-in workflows in [`workflows/`](../workflows). Each library script is the Claude Code adapter; an orchestration describes the same workflow in data, so a second host can be checked against the same expected behaviour. The check runs in Doctrine CI (`docs.yml`): `node scripts/workflow-trace.mjs` and `node --test tests/orchestrations`.

## Layout

```text
orchestrations/
  <name>/
    contract.json        the contract: args and returns (schema subset), phases, roles, tier rules, effects
    fixture.json         canned results by label (agents) and by child workflow name, plus the args under test
    trace.golden.json    the expected trace for every tier the contract lists
```

`<name>` is the script's name: one directory for each entry in `plugin.json` `workflows`. The test `tests/orchestrations/contracts.mjs` fails when the two lists differ.

## Contract

`contract.json` fields:

- `name`, `source` (`workflows/<name>.js`), `description` (one line).
- `tiers`: the intensity tiers checked (a subset of 1, 2, 3).
- `phases`: the script's `meta.phases` titles, in order. Checked against the script, and each must be entered by the script (a `phase('<title>')` call, or an agent call with a `phase: '<title>'` option); a phase the script enters that the contract does not list is a problem too.
- `roles`: each role to a Doctrine profile (`doctrine:<name>`, with an `agents/<name>.md` file) and the phases it runs in. A child workflow is not a role. The header names no roles, so it is not compared with them. The check covers roles in three places: the profile's `agents/` file and the role's phases are checked against the contract (`contractProblems`); every agent call's `agentType` must be a role of the contract, and an agent call placed in a phase must sit in a phase its role lists (`traceProblems`). In a script that declares phases, an agent call with no phase is a problem, so it cannot escape the phase check.
- `args` and `returns`: object schemas in the orchestration subset (below). `args` mirrors the script's header comment: the test checks the argument names, each argument's type family (string, number, boolean, array or object; `integer` reads as number, and a `[string]` header column needs string items), whether it is required (the header text says "optional" or "default" for an optional one; the contract's `required` list must be exactly the others), and the top-level keys of `returns` (read as a shape, not as words in prose), against it. The header must list every top-level return key, early-return keys included.
- `tierRules`: one line per tier, stating the pattern the tier runs. These are descriptive: the check does not compare them with the script header or the trace. Only the tier-1 agent count that a header states is compared, through `maxAgents` below.
- `maxAgents`: a cap on the agent calls a tier may make. The test pins the tier 1 cap of every contract by name in `TIER1_CAPS` in [the contract tests](../tests/orchestrations/contracts.mjs). Every tier-1 agent count a header states, in any wording ("tier 1 is 2 agents", "caps the whole run at 3 agents", "at most 3 agents"), must equal the contract's cap, and the test fails when one differs. The header parser reads three wordings: "tier 1 ... N agents", "tier 1 default N" (implement-node's agent budget) and a lens panel "tier 1: N" ... "plus one judge" (innovate: N lenses and the judge).
- `childBudget`: for each child workflow the script calls, the input field that gives one child run its agent allowance (for example `"implement-node": "agentBudget"`). In pr-backlog-sweep, the child input `tier` selects tier 1 of triage-ci, which allows exactly one agent. For a capped tier the check runs each resolved child call: the child's own script under the child's own fixture, given the tier and allowance the parent passed (also `kind` and `maxRounds` for `fix-round`, since conflicts skip classification), and counts the agent calls it actually makes. Those observed agents are added to the agent calls the script makes directly, so a child that spends more than its allowance, or a parent that gives it more than the cap's remainder, is reported. A child with no entry, an input field that is not a positive count, a run that stops, a missing fixture or child calls of its own is a problem. A test checks each tier-1 allowance against the child contract's own tier-1 cap.
- `effects` describes direct actions. `writes` is `none`, `report` or `worktree`. Only implement-node declares `pushes` and `opensPrs` for its feature branch and draft PR. This also applies when capture-rule or review-fix calls it as a child. Every workflow sets `merges` to `false`.

### The schema subset

Schemas use object (with `properties` and `required`), array (with `items`), string, boolean, number, integer and enum. A `type` may be a union with `null`, for example `["string", "null"]`, where a branch can return null. Other JSON Schema keywords are refused, so every schema reads the same in JSON Schema and in a Ratio package. Extra object properties are allowed.

## Fixture

`fixture.json` holds:

- `args`: the arguments under test. The harness adds `tier` for each tier the contract lists.
- `agents`: the canned result for each agent label, as the script builds it (for example `critic:<id>:r1`). A result is checked against the schema the script passes, so a fixture that breaks a schema fails the test. A `null` entry is an agent that returned no result (it failed): the script gets `null`, and no schema applies.
- `workflows`: the canned result for each child workflow name. A `null` entry is a name the host does not register: the call throws, as a live host would, which exercises the script's fallback.

A label the fixture does not hold returns `null` and is reported as missing, and the check fails. Fixtures are complete for every tier, so a missing label means the fixture or the script changed.

- `failures`: optional early-return cases, keyed by name. Each has `tier`, `agents` (merged over the agents above; a failing agent is `null`), optional `args` and `workflows` overrides, and `expect`: the `labels` the run must reach in order and the `return` fields it must produce. The test runs each case and checks that the return still conforms to `returns`, so a failure path is held to the same schema as a happy path. Failure cases are not golden-traced; their labels are pinned in `expect`. Every orchestration has at least one, and the in-script failure branches (a failed reviewer, scout, classifier, researcher, lens, judge or synthesizer) each have a case, so their result shapes are run, not assumed.

A script that throws stops its own run. The check reports the error and the labels the run reached (and any gaps), and carries on to the next orchestration.

## Trust boundary

`node scripts/workflow-trace.mjs` runs on every pull request in `docs.yml`. The script source it executes is the pull request's own copy of `workflows/<name>.js`, so a pull request can change what runs here. The job holds a read-only token and `persist-credentials: false`, as for every other test it runs, and a pull request can already change test code in the same job, so this step adds no privilege. The check never treats the source as trusted merged code. Two rules bound it:

- The meta literal is parsed by the docs checker's rule-16 parser, never evaluated, before the script runs. A non-literal meta (a call, an assignment or a variable) is refused and the script does not run.
- The contract's `source` must be `workflows/<name>.js`. A contract cannot point the harness at another file.

Recorded exception: the harness runs each script's body with the `AsyncFunction` constructor, the async form of `new Function`. The JavaScript guide says never to pass untrusted strings to `new Function`. This use is an exception, with this reason: the input is the repository's own script (or the pull request's copy of it, as above), not runtime or user input, and a trace needs the script executed in-process. `vm` is not used because it is not a security boundary either, so it would not make the run safer. The exception covers this harness only.

## Golden traces

`trace.golden.json` maps each tier to the events the script made, in order. Each event has these fields, in this order:

| Field | Meaning |
| --- | --- |
| `phase` | the agent's `phase` option, or the current `phase()` title |
| `label` | the agent's `label`, or `workflow:<name>` for a child workflow |
| `profile` | the agent's `agentType` (null for a child workflow) |
| `tier` | the tier of the run |
| `isolation` | the agent's `isolation` option (null when unset) |
| `schema` | a 12-character hash of the agent's schema (null when unset) |
| `promptHash` | a 16-character hash of the rendered prompt (of the input, for a child workflow) |

The prompt hash is what makes the check bite: a changed prompt, label, profile, phase or schema changes the golden and fails the test. The golden is checked, never edited by hand. Regenerate it after a deliberate change, and review the diff before committing:

```text
node scripts/workflow-trace.mjs --write <name>
```

Within a `parallel` or `pipeline` barrier the branches run concurrently. Each branch's own calls keep their order (a verifier before its arbiter), and the branches are listed sorted by content, so the golden does not depend on timing.

## What the check proves

`node scripts/workflow-trace.mjs` runs each script in Node with shims for `agent`, `parallel`, `pipeline`, `phase`, `log`, `workflow`, `args` and `budget` (the script body runs as an async function, so its top-level `await` and `return` work). For every tier it checks:

- the golden trace equals the run, event for event;
- the fixture holds every label and child workflow the run asked for;
- the contract and the fixture are valid before any script runs (an invalid contract is reported as it is, and no script is executed for it);
- the return value conforms to `returns` (when the script finished without an error);
- each agent call names an `agentType` that is a role of the contract, and each phase is a contract phase;
- a tier with a `maxAgents` cap has no more agent calls than that cap, counted as the agent calls the script makes directly plus the agent calls each child run makes when the harness runs it (`childBudget` names the allowance field the parent passes), and no child may exceed its allowance.

The harness's own code returns errors as values: a script error, a missing fixture or a broken schema is a problem on the run, not an exception that stops the CLI.

It does not prove that the workflow works against a live model or a real repository. The canned results stand in for agents, and the trace shows the workflow's shape, not its answers. Live behaviour is covered by the workflows' own runs and by their critics.

## Parity with other hosts

Each contract is the target for a second host. The Ratio adapters (`orchestrations/<name>/main.ratio`, WF-DCT/RATIO) must produce the same golden trace for every tier, with prompt hashes equal. Until they exist, this Node harness is the only parity check, and the contract is a description of the Claude Code scripts.

## Portable runner

Use Node from a trusted checkout or a generated Codex or Antigravity package. The runner executes the installed workflow JavaScript in process. Treat the package, project, profiles, arguments and working directory as trusted inputs. A preview still executes the workflow itself. Never run a pull request's copy with credentials.

```sh
node scripts/workflows/run.mjs --backend fake --all
node scripts/workflows/run.mjs innovate --host codex --print-plan
node scripts/workflows/run.mjs innovate --host generic
```

The first command selects the packaged host automatically (generic in a checkout), checks the golden traces, replays the contracted workflows at every intensity tier with their canned agent and child-workflow results, and reads metadata for any workflow without a contract. The second prints the argv arrays reached with canned answers, using `<private>` for the generated directory. A missing fixture answer yields null, so later calls that depend on it may be absent. Plans never start child processes. Treat output as private because some backends include prompts in argv. The third command runs from the checkout and shows phases and roles for manual execution.

Live CLI integration is unverified. Supply `--args` with JSON following the workflow's header and remove `--print-plan` only when ready to spend the configured host's credentials and budget. Codex uses `codex exec` in workspace-write mode. Antigravity uses `agy` and also offers `--backend gemini-cli` for Gemini. A directly executable CLI must be on PATH. Windows shell wrappers are unsupported. The default limit is 100 agent calls across the workflow tree. Override with `--budget` and a positive integer. Gemini can retry one invalid response per call. A backend failure sets `error` and a nonzero exit. There is no resume or progress UI. Required tools still need to be available to the child, including Imperium MCP and hardware leases for `shepherd-local`.

Model parameters in the portable runner use `economy`, `specialist` or `frontier`. Omitted models use the agent profile tier. The host supplies the default model unless mapped. Set `DOCTRINE_TIERS` to a host-builder tier override JSON file, otherwise the runner looks for `~/.config/doctrine/tiers.json`. For example, `{"economy":{"model":"flash","effort":"low"}}` selects a model and supplies Codex effort. Google backends ignore effort. Workflow intensity (`args.tier`, 1 through 3) is independent of model tiers.

For isolated calls set `DOCTRINE_WORKTREE_ROOT` to the absolute storage root outside the checkout. Start in the intended project with the agreed remote tracking ref already fetched (default `origin/main`). Each writing workflow uses its own branch below `Git-Worktrees/<repository>/feat/`. In `migrate`, each numbered writer gets an independent tree. Its matching validator runs there. The residual and integration reviewers receive all partition snapshots, including paths, tracked diffs and untracked names. Uncommitted edits prevent a verified migration until root commits and verifies them. A clean no-op requires no commit. Other concurrent isolated writers require separate child workflows. The runner removes only a clean tree still at its original commit. It leaves branches intact and reports state, tracked diff and untracked names under `worktrees`. Codex leaves edits for root to inspect and commit. If you provide an existing checkout in workflow arguments, you manage its isolation and cleanup yourself.

Maintainers regenerate the Claude fallback after mapping changes with `node scripts/workflows/tiers.mjs --write` and verify it with `node scripts/workflows/tiers.mjs --check`. Compare the per-call model baseline and backend tests with `node --test tests/xhost/workflow-tiers tests/xhost/workflows`.
