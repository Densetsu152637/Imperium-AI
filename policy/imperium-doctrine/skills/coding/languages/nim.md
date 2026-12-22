# Language guide: Nim

Role: shared. Lane: core. Load when: writing or reviewing Nim code.

## Paradigm

- Procedural and functional with value types: `object` types, `func` for side-effect-free procedures, iterators and templates; `ref object` only for shared or polymorphic state.

## Conventions

- Follow NEP 1: `camelCase` procedures and variables, `PascalCase` types; identifiers are style-insensitive except for the first letter, so keep one spelling.
- Format with nph (or the project's formatter); compile with `--styleCheck:error` where the project enforces NEP 1 naming.
- Errors: exceptions with specific types and `{.raises: [].}` annotations where the project tracks effects, or `Result` types (the `results` package) for expected failure.
- Packages with Nimble; tests with `unittest` or testament.
- Memory management: ORC (default in Nim 2) with destructors; mark ownership with `sink` and `lent` parameters.

## Safety

- `-d:danger` removes all runtime checks; prefer `-d:release`.
- `cast` and `ptr` bypass memory safety; confine them to FFI wrappers.

## Performance

- Prefer `newSeqOfCap` or `setLen` when sizes are known.
- Prefer `openArray` parameters over `seq` for read-only arguments, because callers pass arrays or slices without copying.
- Prefer `sink` parameters and moves over copying large values into containers.
- Prefer `func` and `{.inline.}` for small hot procedures, measured.
- Prefer `add` on a preallocated string or `strutils.join` over repeated `&`.
- Prefer object variants and plain objects over `ref` hierarchies in hot loops.

## Workloads

- Systems tools: release builds with `-d:release`, plus link-time optimisation through the C compiler where measured.
- Async I/O: `asyncdispatch` or Chronos, without blocking calls in async procedures.

## Tooling

- nph check mode in CI
- `nim check`, with selected compiler warnings promoted to errors
- `nimble test`
- Profiling: perf or Valgrind on release builds with debug info (`--debugger:native`)
