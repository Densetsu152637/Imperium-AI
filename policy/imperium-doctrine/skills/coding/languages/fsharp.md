# Language guide: F#

Role: shared. Lane: core. Load when: writing or reviewing F# code.

## Paradigm

- FP-first with algebraic modelling and explicit effects, plus idiomatic .NET interop, per the [language defaults](${CLAUDE_PLUGIN_ROOT}/skills/coding/conventions.md#language-defaults): records and discriminated unions, exhaustive `match`, pipelines (`|>`), immutable by default.

## Conventions

- Follow the F# style guide and coding conventions: `camelCase` values and functions, `PascalCase` types, modules and members.
- Format with Fantomas; lint with FSharpLint.
- Errors: `Result` and `Option` for expected failure with computation expressions (`result { }` from a library or custom builders); exceptions for exceptional cases and at .NET boundaries.
- Async: `task { }` for .NET interop and performance, `async { }` where its cancellation model is wanted; pass `CancellationToken`.
- File order matters: dependencies before dependents in the project file.

## Safety

- Incomplete pattern matches are warnings; make them errors.
- `null` from .NET APIs: check at the boundary (`Option.ofObj`).
- Mutable records and `ref` cells shared across threads need synchronisation.

## Performance

- Prefer arrays and `Array` module functions over lists in hot or indexed code, because lists are linked.
- Prefer `[<Struct>]` records and unions for small, short-lived values, because they avoid heap allocation.
- Prefer `Seq` for lazy, partly consumed pipelines and arrays or lists for repeatedly enumerated data, because `Seq` re-evaluates.
- Prefer `inline` for small generic numeric functions in hot paths.
- Prefer `Span<T>` and `ReadOnlySpan<T>` for parsing, and `StringBuilder` or `String.concat` for building text.
- Prefer `task { }` over `async { }` in hot .NET-facing code, because it has lower overhead.

## Workloads

- Data scripts: FSharp.Data type providers for CSV and JSON, Deedle or a dataframe library for analysis.
- Web: Giraffe, Saturn or Falco on ASP.NET Core with async I/O throughout.

## Tooling

- `dotnet fantomas --check .`
- FSharpLint (`dotnet fsharplint lint`)
- `dotnet test` (Expecto, xUnit or NUnit)
- BenchmarkDotNet; `dotnet-trace` for profiling
