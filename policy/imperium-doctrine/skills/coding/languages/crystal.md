# Language guide: Crystal

Role: shared. Lane: core. Load when: writing or reviewing Crystal code.

## Paradigm

- Object-oriented with Ruby-like syntax and static types: classes for stateful objects, `struct` for small immutable values, blocks and `Enumerable` for transformations.

## Conventions

- Ruby-like naming: `snake_case` methods and variables, `PascalCase` types, `SCREAMING_SNAKE_CASE` constants.
- Format with `crystal tool format`; lint with Ameba.
- Type annotations on public method signatures; union types with `nil` (`String?`) handled explicitly.
- Errors: exceptions with specific classes; `ensure` for cleanup.
- Dependencies with shards (`shard.yml` and `shard.lock`).

## Safety

- `not_nil!` and `.as()` raise at runtime; prefer `if` checks or `try`.
- Fibers share memory; protect shared state with channels or `Mutex` when multithreading is enabled.

## Performance

- Prefer `struct` over `class` for small, short-lived values, because structs live on the stack and are passed by value.
- Prefer `String.build` or `IO::Memory` over repeated `+` for building strings.
- Prefer `Array.new(capacity)` style preallocation and `Slice` for raw buffers.
- Prefer iterators (`each`, `.each.map`) over building intermediate arrays for large chains.
- Prefer `--release` builds for benchmarking and production.

## Workloads

- Web services: fibers with non-blocking I/O; bounded channels between producers and consumers.

## Tooling

- `crystal tool format --check`
- `ameba`
- `crystal spec`
- Profiling: perf on `--release --debug` builds
