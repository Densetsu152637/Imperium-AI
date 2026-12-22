# Design and readability guide

Role: shared. Lane: core. Load when: creating files or modules, adding substantial code, or reviewing code for coupling, dispatch, readability and documentation.

Load under the [coding standards loading rule](${CLAUDE_PLUGIN_ROOT}/skills/coding/SKILL.md#apply-these-rules), with the [maintainability guide](${CLAUDE_PLUGIN_ROOT}/skills/coding/maintainability.md), which holds the size limits, change hygiene and the [review classification](${CLAUDE_PLUGIN_ROOT}/skills/coding/maintainability.md#review) for these rules. [Function and class structure](${CLAUDE_PLUGIN_ROOT}/skills/coding/patterns/structure.md) holds the design rules both build on.

## Large dispatch fix

A `match` or `switch` that crosses a [large dispatch](${CLAUDE_PLUGIN_ROOT}/skills/coding/maintainability.md#large-dispatch) threshold is fixed this way.

Preferred fix: inject the handler itself, not a registry the consumer looks up.

1. Each case becomes its own handler implementing one interface, trait or protocol.
2. A factory resolves the key to a handler once, at the composition root or wiring time where the kind is known (configuration load, session or connection setup, construction). A registry or map is acceptable only inside that factory; an unknown key fails there, at wiring time.
3. The consumer receives the resolved handler by injection (constructor, parameter or field) and calls it, with no map lookup or match in the consumer or the hot path.

A per-call lookup is a review finding unless the key truly varies per call, such as the message type in a router; even then the router looks up once at the edge and hands the resolved handler onward.

Language notes (idioms and pitfalls are in each [language guide](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/README.md)):

- **Rust** ([guide](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/rust.md)): inject `Box<dyn Trait>` or a generic `T: Trait`; prefer generics for static dispatch on hot paths.
- **TypeScript and JavaScript** ([guide](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/typescript-javascript.md); React also loads the [React guide](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/react.md)): pass the handler object or function; in React, provide it through a prop or context.
- **Python** ([guide](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/python.md)): inject the `Protocol` instance.
- **Go** ([guide](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/go.md)): inject the interface value.

When the set of cases is closed and compile-time checking matters, prefer an exhaustive enum over a stringly-keyed registry.

### Hosted-loader exception

In a host whose loader refuses `$` (the plugin API object) unless it is passed a named function declaration, as hooks modules of some hosts do, handlers cannot be injected or resolved by a factory. Command and action dispatch there stays a `switch` of one-line delegations to named function declarations: each arm is a single call, with no logic, and the arms hold no inline functions. This form is allowed at any arm count; the review does not flag it as a [large dispatch](${CLAUDE_PLUGIN_ROOT}/skills/coding/maintainability.md#large-dispatch). Any logic in an arm moves into the named function; a dispatch outside such a host still follows the fix above.

## Decoupling and interfaces

- At I/O and substitution boundaries (storage, network, clock, external services, or a second real implementation) depend on a narrow interface, trait or protocol that names only the operations the caller uses, not on a concrete type; elsewhere, concrete types are fine ([interfaces at real boundaries](${CLAUDE_PLUGIN_ROOT}/skills/coding/patterns/structure.md#class-and-module-structure)).
- Pass dependencies in (constructor, function argument or context) instead of reading globals, singletons or environment variables deep in the code; read configuration once at startup and pass it down.
- No cyclic dependencies between modules or packages. Go and Rust crates reject them at build time; within a crate or package, check with `madge --circular` or ESLint `import/no-cycle` (TypeScript and JavaScript), `import-linter` or `pydeps` (Python), or the project's equivalent. Break a cycle by moving the shared piece into a lower module or by inverting the dependency through an interface.
- Keep a small, documented public surface and private internals; a caller that reaches into another module's internals is a coupling defect.
- Keep the domain independent of frameworks and transport: HTTP handlers, CLI parsing, ORM models and message formats convert to and from domain types at the edge.
- Do not leak implementation types across layers: a storage row, an HTTP client response or a third-party library type stops at the adapter that owns it; return domain types or the module's own error type instead.
- One responsibility per module; a module whose description needs "and" is two modules.

## Readability

- Names reveal intention and units (`timeout_ms`, `retry_limit`, `is_expired`); no abbreviations a newcomer would have to decode, and no single letters outside short loops and conventional math.
- No magic numbers or strings: give limits, timeouts, status codes and repeated literals a named constant beside their use or in the owning module.
- Comments explain why (constraints, trade-offs, links to issues or specifications), not what the next line does; delete comments that restate the code.
- Every public function, method, type and interface, trait or protocol carries a doc comment in the language's standard form (rustdoc `///`, JSDoc or TSDoc, docstrings, Go doc comments; see the [language guide](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/README.md)). It states purpose, inputs and outputs, errors, panics or throws, and non-obvious side effects; an interface's comment states the contract implementers keep. A private helper gets one only when its name and signature leave the intent unclear.
- In a function over 100 lines (only an exempt kind) and in a state machine, give each major block, state or transition group a short comment on what it does and why, where the doc comment cannot carry it; block level, not line-by-line narration.
- Each boundary returns one consistent error type or result shape; translate lower-level errors there instead of letting each caller see a different library's errors ([errors](${CLAUDE_PLUGIN_ROOT}/skills/coding/conventions.md#errors-and-asynchronous-work)).
- Delete dead code, commented-out code and unused parameters, imports and feature flags in the code you change; version control keeps the history.
- Replace boolean flag parameters with an enum, two named functions or an options type; keep parameter counts within the limits by grouping related values into a struct or options object.
- Prefer composition to inheritance; inheritance deeper than two levels below a framework base class needs a stated reason.
- Make data immutable by default and mutate only locally ([immutability](${CLAUDE_PLUGIN_ROOT}/skills/coding/patterns/functional.md#immutability-and-copy-on-update)).

## Duplication

- Extract shared code at the third occurrence when the copies share one reason to change (rule of three); two copies may stay. Coincidentally similar code that changes for different reasons stays separate ([function reuse](${CLAUDE_PLUGIN_ROOT}/skills/coding/patterns/structure.md#function-reuse)).
- No premature abstraction: no interface with one implementation and no test double, no generic parameter with one instantiation, no plugin point without a second plugin.

## Testability

- A pure core needs no mocks: test it with inputs and expected outputs.
- Put a seam (an interface, a function parameter or an injected client) at each I/O boundary so tests can substitute a fake; do not mock what you own inside the core.
- Code that needs a global reset, a sleep or a live service to test is a design smell; fix the seam rather than the test.
