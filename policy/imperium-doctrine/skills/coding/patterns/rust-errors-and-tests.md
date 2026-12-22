# Pattern guide: Rust failure semantics and tests

Role: shared. Lane: core. Load when: designing, implementing or reviewing the error paths, exit codes or tests of a Rust command-line tool.

Load under the coding standards loading rule when you write or review fallible Rust code or its tests. Existing project conventions win. Pair with the [Rust language guide](../languages/rust.md). The general rule behind this guide is [Result first](../conventions.md#result-first).

## Failure semantics

- Decide what each failure means before you write the error type. Expected failures (a missing file, bad input, a denied permission) are values. Bugs and broken invariants may panic.
- Return `Result` from every fallible function. Propagate with `?`, and add context where the error crosses a module boundary. Keep the original cause.
- In a library, keep the error type small and matchable. In a binary, collect the context into one report type at `main`.
- Map each outcome to one exit code. Success exits 0. Usage errors and runtime failures use distinct non-zero codes, and the table is documented.
- Do not call `exit` from library code. Return the outcome and let `main` choose the code.
- Send diagnostics to stderr and results to stdout, so pipelines stay clean.
- Never report success after a failed step. A tool that wrote some output and then failed exits non-zero.

## Partial success

- Choose the batch policy up front: stop at the first failure, or keep going and report every failure. Do not let the policy emerge by accident.
- A run that keeps going must say what it did, what it skipped and what failed. A count alone hides which items failed.
- The run exits non-zero when any item failed, even if most items succeeded.
- Make each item independent. A failed item must not leave half-written output that the next item reads.
- Run cleanup on every path, including failure. Use a guard type whose `Drop` removes temporary resources.

## Test isolation

- Do not share process-wide registries, global loggers, environment variables, current directories or static caches between tests that run in parallel. If a test must change one, serialize it behind a lock or run it alone, and say why in a comment.
- Give each test its own temporary directory and remove it afterwards. Never write into the source tree.
- Derive every expected value independently of the code under test. Take the oracle from the specification, a hand-worked example or a simpler second method. A test whose expected value calls the function it checks passes even when that function is wrong.
- For command tests, assert the exit code, stdout and stderr separately and exactly. "Non-zero" is not an assertion about the right failure.
- Keep unit tests free of real clocks, network access and filesystem access outside their temporary directory. Inject those dependencies.
- Test each failure path as deliberately as the success path. Every exit code and every partial-success report needs a test.

## Panics and test helpers

- Use `unwrap` or `expect` only in tests and at documented invariants, as the [Rust guide](../languages/rust.md#conventions) states.
- In test setup, `expect` with a clear message is acceptable, because a failed setup should stop the test at once.
