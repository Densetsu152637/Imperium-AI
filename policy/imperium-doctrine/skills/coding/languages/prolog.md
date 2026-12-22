# Language guide: Prolog

Role: shared. Lane: core. Load when: writing or reviewing Prolog code.

## Paradigm

- Declarative logic programming: relations defined by clauses, pure where possible, with side effects (I/O, database updates) isolated in a few predicates.

## Conventions

- Follow the "Coding Guidelines for Prolog" (Covington and others): `snake_case` predicate names that describe relations, `CamelCase` variables, input arguments before outputs, mode and determinism documented in comments (`%! name(+In, -Out) is det.` in SWI-Prolog's PlDoc).
- Modules with explicit export lists; library predicates (`library(lists)`, `library(apply)`, `library(yall)`) over hand-written equivalents.
- Errors: throw ISO error terms (`must_be/2`, `type_error/2`, `domain_error/2`); `catch/3` at boundaries.
- Use CLP(FD) or CLP(Z) for integer arithmetic that should work in all directions.

## Safety

- Red cuts (cuts that change meaning) make code order-dependent; prefer green cuts, `once/1`, or if-then-else.
- `assert`/`retract` for program state create hidden global state; pass state as arguments.
- Left recursion loops forever under standard resolution; reorder goals or use tabling.
- Unexpected choice points leak memory and produce extra solutions; check determinism of predicates intended to be `det`.

## Performance

- Prefer first-argument indexing by putting the most discriminating argument first, because the engine selects clauses without creating choice points (SWI-Prolog also indexes on other arguments just in time).
- Prefer tail-recursive predicates with accumulators over non-tail recursion on long lists.
- Prefer tabling (`:- table`) for predicates with repeated subgoals or left recursion, because it memoises answers.
- Prefer `atom_codes`, strings or `format/3` with `with_output_to/2` over repeated `atom_concat` in loops.
- Prefer `library(assoc)`, `library(rbtrees)` or dicts over linear `member/2` searches on large collections.

## Workloads

- Constraint problems: CLP(FD) with labelling strategies (`ff`, `bisect`) chosen per problem.
- Parsing: DCGs (`-->`) with `phrase/2`.

## Tooling

- SWI-Prolog: `check/0` for undefined and unused predicates, plunit tests (`run_tests/0`), `profile/1` for profiling
- Other systems (Scryer, SICStus, GNU Prolog): their test frameworks and profilers
