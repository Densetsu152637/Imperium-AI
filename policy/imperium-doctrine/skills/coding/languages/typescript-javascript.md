# Language guide: TypeScript and JavaScript

Role: shared. Lane: core. Load when: writing or reviewing TypeScript or JavaScript code in any runtime or framework; framework guides add to it.

## Paradigm

FP is the default paradigm, per the [language defaults](${CLAUDE_PLUGIN_ROOT}/skills/coding/conventions.md#language-defaults) and the [functional rules for TypeScript and JavaScript](${CLAUDE_PLUGIN_ROOT}/skills/coding/patterns/functional.md#typescript). New code follows these rules; a deviation needs a stated reason.

- The default unit is a pure function: data in, data out, no hidden state, no `this`. Build behaviour by composing small functions.
- Immutability by default: `const`, `readonly` properties and `ReadonlyArray`; never mutate inputs in place. Update with spread or `structuredClone`, and use `toSorted`, `toReversed`, `toSpliced` and `with` over `sort`, `reverse`, `splice` and index assignment. `let` only for a local accumulator where the pure form is clearly worse.
- Expressions over statements: `map`, `filter`, `reduce` and `flatMap` over loops for transformations; a loop is fine on a measured hot path or for early exit. Choose values with ternaries or a `switch` in a helper that returns per case and ends with a `never` check.
- No module-level mutable state or singletons. Pass dependencies (I/O, clock, randomness, config) as parameters or a deps object, keeping I/O at the edges so the core is testable without mocking globals.
- Errors are values: every fallible operation, sync or async, returns a `Result<T, E>` (a discriminated union, or the project's `Result` or `Either` type) or another monadic value. Compose with `map`, `flatMap`, `andThen` and `match`, never `try`/`catch` chains. Programmer errors and invariant violations are Results too; there is no separate throw path and no throwing assert helper.
- `throw` appears only inside async code, where it becomes a rejected Promise; the boundary that awaits it converts it with a `toResult(promise)` helper, so callers never see an exception. Synchronous code never throws; wrap third-party code that throws synchronously at the edge in a `tryCatch(() => ...)` helper that returns a Result.
- Classes only where a framework or API requires one, or for an encapsulated resource lifecycle (a connection, a pool); never to group functions, which belong in a module.
- In a host whose loader refuses `$` unless it is passed a named function declaration, as hooks modules of some hosts do, dispatch stays a `switch` of one-line delegations to named function declarations ([hosted-loader exception](${CLAUDE_PLUGIN_ROOT}/skills/coding/design.md#hosted-loader-exception)).

## Conventions

- Naming: `camelCase` values and functions, `PascalCase` types and classes, `UPPER_CASE` for true constants; kebab-case file names unless the project uses another scheme.
- Format with Prettier (or Biome); lint with ESLint flat config (`eslint.config.js`) using `@eslint/js` recommended and typescript-eslint `strictTypeChecked` plus `stylisticTypeChecked`; add the framework's lint plugin where one is used (such as `eslint-plugin-vue` or `eslint-plugin-svelte`).
- TypeScript: `strict: true`, `noUncheckedIndexedAccess`, `exactOptionalPropertyTypes` where the codebase allows; `unknown` at boundaries with runtime validation (Zod, Valibot or the project's validator); `satisfies` to check a literal against a type without widening it.
- Types: prefer type aliases and interfaces that describe data over classes; derive related types (`Pick`, `Omit`, mapped types, `typeof` a const) instead of restating them; brand primitive IDs (`string & { readonly __brand: 'UserId' }`) where mixing them up would be a defect.
- Errors: Results per Paradigm; a typed library (neverthrow, Effect) is optional and a hand-rolled union is fine. Error values and rejections are `Error` subclasses with `cause`; type `catch` bindings as `unknown` and narrow; handle every promise (`no-floating-promises`); use `try`/`finally` or `using` (explicit resource management) for cleanup. In a codebase that throws, convert at its existing throw boundaries and return Results from new code.
- Modules: ES modules, named exports, no circular imports; keep side effects out of module top level.
- JavaScript without TypeScript: JSDoc types checked with `// @ts-check` or `checkJs` where possible.

## Safety

- Never pass untrusted strings to `eval`, `new Function` or HTML sinks such as `innerHTML`; use text APIs or a sanitiser.
- Use `===`; beware `typeof null === 'object'`, `NaN`, and falsy `0` and `''` with `||` (use `??`).
- Prototype pollution: never merge untrusted objects into plain objects with recursive assign; use `Map` or `Object.create(null)` for dictionaries keyed by input.
- Use `structuredClone` rather than `JSON.parse(JSON.stringify(x))` when a deep copy is needed, for correctness (it keeps `Date`, `Map`, `Set` and cycles), not speed.
- Numbers above `Number.MAX_SAFE_INTEGER` lose precision; use `BigInt` or strings for 64-bit IDs.
- Node.js: validate paths against traversal, never pass untrusted input to `child_process.exec` (use `execFile` with arguments), pin and audit dependencies.
- Async: cancel in-flight work with `AbortController` and guard against stale responses ([errors and asynchronous work](${CLAUDE_PLUGIN_ROOT}/skills/coding/conventions.md#errors-and-asynchronous-work)); give every network call a deadline (`AbortSignal.timeout`, combined with a caller's signal through `AbortSignal.any`).
- `Promise.all` rejects on the first failure and leaves the rest running; pass them a shared signal to stop them, or use `Promise.allSettled` when every outcome matters.

## Performance

- Prefer `Map` and `Set` over arrays for repeated lookups (O(1) vs O(n) `includes` or `find`).
- Prefer `Promise.all` (or a bounded pool) for independent async calls over sequential `await` in a loop, because the waits overlap.
- Prefer one pass (`for...of` or `reduce`) over chained `filter().map().slice()` on large arrays in hot paths, because each step allocates an intermediate array.
- Prefer stable object shapes (initialise all properties in the constructor or literal, same order) over adding or deleting properties later, because engines optimise monomorphic shapes.
- Prefer typed arrays (`Float64Array`, `Uint8Array`) for large numeric data, because they are contiguous and unboxed.
- Prefer streaming (Node streams, `ReadableStream`, `for await`) over buffering whole files or responses.
- Prefer `array.join` or template literals over repeated `+=` on very large strings only where measured; modern engines handle moderate concatenation well.
- Prefer worker threads or Web Workers for CPU-heavy work, because the event loop is single-threaded.
- Prefer dynamic `import()` for rarely used code over loading it up front; prefer tree-shakeable ES module imports over whole-library imports.
- Prefer structural sharing (copying only the changed path) over deep copies of large state, because deep copies cost time proportional to the whole object.

## Workloads

- Browser frontends: split code by route and lazy-load heavy modules and below-the-fold images; virtualise long lists; enforce bundle-size budgets in CI.
- Node.js servers: reuse HTTP agents and database pools; never use synchronous `fs` calls in request paths; stream large bodies; move CPU work to `worker_threads`.
- Data transformation: stream JSON Lines or CSV with streaming parsers; batch database writes.
- CLIs: minimise top-level imports for fast startup; bundle with esbuild for distribution.
- Libraries: ship ES modules with type declarations, mark `sideEffects: false` in `package.json` when true, and keep runtime dependencies few.

## Tooling

- `prettier --check .` (or `biome check`)
- `eslint .` with type-aware rules, `prefer-const` and `no-throw-literal`, plus `eslint-plugin-functional` (`no-throw-statements` with its async allowance, `allowToRejectPromises` or `allowInAsyncFunctions` by version; `no-let`; `immutable-data`; `no-this-expressions`; `prefer-readonly-type` or its successor `prefer-immutable-types`), tuned per project. Exempt framework-required mutation such as ref writes through the rule's ignore patterns (for example `.current`), and framework-required or lifecycle classes from `no-this-expressions` per file or with an inline justification
- `tsc --noEmit` for type checking
- Test runner: Vitest, Jest or `node --test`
- `npm audit` (or the package manager's audit) for dependencies
- Profiling: Chrome DevTools Performance panel, `node --cpu-prof`
- Browser frontends: Lighthouse (or Lighthouse CI) and the `web-vitals` library for Core Web Vitals; a bundle analyser for size budgets
