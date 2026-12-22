# Language guide: Julia

Role: shared. Lane: core. Load when: writing or reviewing Julia code.

## Paradigm

- Functional and generic with multiple dispatch: small functions specialised by type, immutable `struct`s by default, mutating functions named with `!`.

## Conventions

- Follow the Julia style guide (Blue style is common): `snake_case` functions, `PascalCase` types and modules, `!` suffix for functions that mutate arguments.
- Format with JuliaFormatter; quality checks with Aqua.jl and static analysis with JET.jl.
- Errors: throw specific exception types; return `nothing` or a result type for expected absence.
- Packages: `Project.toml` and `Manifest.toml`, code in `src/`, tests in `test/runtests.jl`.

## Safety

- Type piracy (extending methods of types you do not own for functions you do not own) changes behaviour globally; avoid it.
- `@inbounds` removes bounds checks; use only on proven indices.
- Integer overflow wraps silently for machine integers.

## Performance

- Prefer type-stable functions (return type depends only on argument types), because instability forces dynamic dispatch and boxing; check with `@code_warntype` or JET.
- Prefer passing data as function arguments over non-constant globals (or mark them `const`).
- Prefer concrete field types in structs (or type parameters) over abstract field types.
- Prefer in-place operations (`mul!`, `.=` broadcasting, `!` functions) and preallocated outputs in hot loops.
- Prefer `@views` or `view` over slicing copies when only reading.
- Prefer column-major access (inner loop over the first index), because arrays are column-major.
- Prefer StaticArrays for small fixed-size vectors and matrices.
- Prefer putting hot code inside functions, because top-level code is not compiled as efficiently.

## Workloads

- Numeric: fused broadcasting (`@.`), BLAS-backed linear algebra, `Threads.@threads` or `@spawn` for parallel loops.
- Startup latency: precompile workloads (PrecompileTools) and package images; keep scripts in packages.

## Tooling

- JuliaFormatter check in CI
- `Pkg.test()` with the `Test` standard library; Aqua.jl and JET.jl in the test suite
- Benchmarks and profiling: BenchmarkTools (`@btime`, `@benchmark`), the `Profile` standard library with ProfileView
