# Language guide: Clojure

Role: shared. Lane: core. Load when: writing or reviewing Clojure or ClojureScript code.

## Paradigm

- Functional with immutable persistent data: plain maps and vectors for data, pure functions, state in atoms or refs at the edges, protocols and multimethods for polymorphism.

## Conventions

- Follow the community Clojure Style Guide: `kebab-case` names, predicates ending in `?`, side-effecting functions often ending in `!`, namespaces matching file paths.
- Format with cljfmt; lint with clj-kondo.
- Specify data with clojure.spec or Malli at boundaries.
- Errors: `ex-info` with data maps; catch at boundaries.
- Dependencies in `deps.edn` (or Leiningen `project.clj`).

## Safety

- Lazy sequences realised outside a `with-open` scope read closed resources; realise with `doall` or use `run!` and transducers inside the scope.
- Reading untrusted EDN with `clojure.core/read-string` can evaluate code; use `clojure.edn/read-string`.

## Performance

- Prefer type hints to remove reflection in hot code (set `*warn-on-reflection*` to `true`), because reflective calls are slow.
- Prefer transducers (`into`, `transduce`, `sequence` with `xform`) over chained lazy sequence functions, because they avoid intermediate sequences.
- Prefer `reduce` and `run!` over `doseq` with lazy chains for eager processing.
- Prefer transients for building large collections locally, then `persistent!`.
- Prefer records or `deftype` with type hints for hot field access, and primitive arrays for numeric loops.
- Prefer keywords as map keys and keyword lookup (`(:k m)`).

## Workloads

- Services: Ring with async handlers or a non-blocking server; core.async channels with bounded buffers.
- Data: transducers over large inputs; tech.ml.dataset for tabular work.

## Tooling

- `cljfmt check`
- `clj-kondo --lint src test`
- Tests: `clojure.test` with a runner such as Kaocha
- Benchmarks and profiling: criterium, clj-async-profiler
