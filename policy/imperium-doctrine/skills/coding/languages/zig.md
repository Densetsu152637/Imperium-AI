# Language guide: Zig

Role: shared. Lane: core. Load when: writing or reviewing Zig code.

## Paradigm

- Data-oriented and procedural with explicit memory ownership: plain structs, slices, explicit allocators passed as parameters, `comptime` generics instead of runtime polymorphism.

## Conventions

- Style per the language reference: `camelCase` functions, `snake_case` variables and fields, `PascalCase` types (and functions returning types).
- Format with `zig fmt`; the compiler rejects unused locals and parameters, so no separate linter is usual.
- Errors: error unions (`!T`) with `try` to propagate and `catch` to handle; `errdefer` for cleanup on failure, `defer` for unconditional cleanup; `unreachable` only for proven invariants.
- Functions that allocate take an `std.mem.Allocator` parameter; document who frees.
- Pin the Zig version in the project, because the standard library changes between releases.

## Safety

- `ReleaseFast` and `ReleaseSmall` remove safety checks (bounds, overflow, `unreachable`); ship `ReleaseSafe` unless measured need says otherwise.
- Slices of freed or resized memory dangle; avoid holding slices into an `ArrayList` across appends.
- Test with `std.testing.allocator`, which reports leaks.

## Performance

- Prefer an arena allocator for request- or frame-scoped allocations freed together, because one free replaces many.
- Prefer `ensureTotalCapacity` or `initCapacity` before appending a known number of items.
- Prefer struct of arrays (`std.MultiArrayList`) for hot loops over many items reading few fields.
- Prefer `comptime` parameters to specialise hot code over runtime branching on configuration.
- Prefer `@Vector` SIMD types for data-parallel arithmetic, measured.
- Prefer buffered readers and writers over unbuffered file I/O.

## Workloads

- Systems tools and embedded: no hidden allocations, fixed buffers, cross-compilation via `zig build -Dtarget=`.
- C interop: `@cImport` or translated headers, with Zig wrappers that convert errors and ownership.

## Tooling

- `zig fmt --check .`
- `zig build test`
- Profiling: perf, Valgrind Callgrind or Tracy
