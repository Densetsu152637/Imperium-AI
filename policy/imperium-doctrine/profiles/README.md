# Subagent profiles

Role: root. Lane: core. Load when: choosing the profile for an assignment.

Profiles describe execution focus, not delegation authority. Every leaf assignment names exactly one profile from these tables; if none fits exactly, name the closest and report the recurring gap as a candidate profile. Each profile is a plugin agent (`agents/<profile>.md`): dispatch it as `doctrine:<profile>` (for example `doctrine:implementer`), whose body is the profile and whose domain skill is preloaded; where that agent type is unavailable, dispatch `general-purpose` and the leaf reads just its agent file `agents/<profile>.md` in the plugin root folder (a plugin-root variable in its links means that folder). Every subagent is a leaf and loads the [leaf entrance](../workflows/AGENTS.leaf.md); a profile suits a narrow or wide goal alike. Root may use these profiles for direct execution.

| Assignment | Profile | Expected result |
| ---------- | ------- | --------------- |
| Locate and explain relevant code/evidence | [Explorer](../agents/explorer.md) | Focused path/dependency map |
| Implement an agreed change | [Implementer](../agents/implementer.md) | Cohesive change and focused checks |
| Write or update docs from the final implementation | [Documenter](../agents/documenter.md) | Doc paths or "no documentation impact" reason, plus defects found |
| Author tests and regression reproductions | [Tester](../agents/tester.md) | Behavior tests, run results, coverage gaps |
| Execute acceptance checks | [Validator](../agents/validator.md) | Criterion-specific verdicts |
| Challenge correctness and consequential assumptions | [Critic](../agents/critic.md) | Substantiated findings and resolving checks |

Combine the generic profiles with the [applicable domain workflows](../workflows/AGENTS.leaf.md#leaf-index); root supplies owners in the instruction manifest. A domain workflow creates no new role and grants no permission to change the artifact.

## Domain profiles

Each domain profile pre-binds one workflow (or modality set) to a recurring assignment. It still creates no new role or permission; the workflow and assignment limits govern.

| Assignment | Profile | Workflow | Expected result |
| ---------- | ------- | -------- | --------------- |
| Gather and assess external evidence for a subquestion | [Researcher](../agents/researcher.md) | skill `doctrine:research` | Cited evidence ledger with confidence |
| Reproduce and establish a failure's cause | [Debugger](../agents/debugger.md) | skill `doctrine:debugging` | Reproduction, evidenced cause, proposed repair |
| Analyse data and statistical claims | [Analyst](../agents/analyst.md) | skill `doctrine:data-analysis` | Reproducible answer with uncertainty |
| Design options and decide on an architecture | [Architect](../agents/architect.md) | skill `doctrine:architecture` | Decision record and migration plan |
| Invent new approaches for an open problem beyond the obvious options | [Innovator](../agents/innovator.md) | skill `doctrine:research` (prior art) | Proposals tiered Strong, Medium, Weak, with novelty labels and cheapest tests |
| Review threats and vulnerabilities | [Auditor](../agents/auditor.md) | skill `doctrine:security-assessment` | Substantiated findings and coverage |
| Drive real user journeys | [Navigator](../agents/navigator.md) | skill `doctrine:browser-verification` | Per-journey verdicts with evidence |
| Inspect actual visual, audio, or video media | [Inspector](../agents/inspector.md) | skill `doctrine:media-analysis` | Per-artifact verdicts with coverage |
| Probe hardware, rank and benchmark local models | [Model scout](../agents/model-scout.md) | [local models](../skills/dispatch/local-models.md) | Ranked choice, benchmarks, download proposals |

Follow an Innovator with a critic, which may re-tier its ideas, and optionally an architect to decide among the Strong ones; it never certifies its own ideas. When the owner says "innovation loop", alternate the same Innovator and a fresh-context critic until they converge, per [innovation loop](../skills/review-gates/critic-rounds.md#innovation-loop).

Add a profile only for a recurring distinct responsibility.
