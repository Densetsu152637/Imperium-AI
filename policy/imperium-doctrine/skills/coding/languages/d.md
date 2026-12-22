# Language guide: D

Role: shared. Lane: core. Load when: writing or reviewing D code.

## Paradigm

- Multi-paradigm with a functional and range-based core: structs for values, ranges and `std.algorithm` for transformations, classes for polymorphic or lifecycle-bound objects.

## Conventions

- Follow the D style: `camelCase` functions and variables, `PascalCase` types, module names lower case.
- Format with dfmt; lint with D-Scanner; build and manage packages with dub.
- Attributes: `@safe` by default for new code, `pure`, `nothrow`, `@nogc` where they hold; `const` and `immutable` for data that does not change.
- Errors: exceptions for failures, `assert` and contracts (`in`, `out`) for invariants; `scope(exit)` and `scope(failure)` for cleanup.
- Tests in `unittest` blocks next to the code.

## Safety

- `@system` and `@trusted` code needs review; keep `@trusted` wrappers small.
- `-release` removes asserts and bounds checks in `@system` code; keep `-boundscheck=safeonly` or on unless measured.
- Slices share memory; appending to a slice may or may not reallocate, so do not rely on aliasing after append.

## Performance

- Prefer lazy ranges (`map`, `filter`) piped into a single eager consumer over intermediate arrays.
- Prefer `std.array.appender` or `reserve` over repeated `~=` on arrays in loops.
- Prefer structs (stack, value semantics) over classes (GC heap) for small data.
- Prefer `@nogc` code and manual or allocator-based memory in latency-sensitive paths, because GC collections pause.
- Prefer LDC or GDC with `-O3` for release builds over DMD, which compiles fast but optimises less.

## Workloads

- Systems and tools: `-betterC` for runtime-free code where needed; `std.parallelism` for data-parallel loops.

## Tooling

- `dfmt` check and `dscanner --styleCheck`
- `dub test`
- Profiling: perf, or DMD's `-profile` instrumentation
