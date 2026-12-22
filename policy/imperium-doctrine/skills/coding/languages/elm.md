# Language guide: Elm

Role: shared. Lane: core. Load when: writing or reviewing Elm code.

## Paradigm

- Pure FP with The Elm Architecture: `Model`, `update`, `view`, with effects as `Cmd` and `Sub`; custom types make impossible states unrepresentable.

## Conventions

- `camelCase` values and functions, `PascalCase` types and modules; one module per file matching its name.
- Format with elm-format (no configuration); lint with elm-review using a checked-in rule configuration.
- Errors: `Maybe` and `Result`; decode all external data with `Json.Decode` at the boundary.
- Keep `update` small by delegating to helper functions per message group.

## Safety

- Ports are the only JavaScript boundary; validate data crossing them with decoders.
- `Debug` functions are rejected by `elm make --optimize`; remove them before release.

## Performance

- Prefer `Html.Lazy` for views whose inputs rarely change, because unchanged lazy nodes skip diffing.
- Prefer `Html.Keyed` for lists with insertions and removals, because keyed nodes avoid rebuilding siblings.
- Prefer `Dict` and `Set` over `List` lookups for repeated membership checks, and `Array` for indexed access.
- Prefer `elm make --optimize` and a minifier for production builds.

## Workloads

- Large lists: render only visible rows and keep derived data in the model rather than recomputing in `view`.

## Tooling

- `elm-format --validate .`
- `elm-review`
- `elm-test`
