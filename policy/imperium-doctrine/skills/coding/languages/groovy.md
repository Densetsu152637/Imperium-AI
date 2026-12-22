# Language guide: Groovy

Role: shared. Lane: core. Load when: writing or reviewing Groovy code, including Gradle Groovy DSL and Jenkins pipelines.

## Paradigm

- Object-oriented on the JVM with functional collection methods (`collect`, `findAll`, `inject`); closures for DSLs and callbacks.

## Conventions

- Java-like naming: `camelCase` methods and variables, `PascalCase` classes; omit semicolons and redundant `return` and `public` per the Groovy style guide.
- Lint with CodeNarc (npm-groovy-lint wraps it with formatting).
- Static typing: annotate application classes with `@CompileStatic` (or `@TypeChecked`) unless dynamic features are needed.
- Errors: exceptions as in Java; try-with-resources or `withCloseable` and `withReader` for resources.
- Gradle: prefer the Kotlin DSL for new builds where the project allows; keep build logic in convention plugins rather than large scripts.

## Safety

- `GString` and `String` are different types; a `GString` used as a map key does not match the equal `String` key.
- Dynamic dispatch hides typos until runtime; static compilation catches them.
- Jenkins pipelines: never interpolate secrets into shell strings with double quotes; use single-quoted strings and environment variables.

## Performance

- Prefer `@CompileStatic` in hot code, because dynamic dispatch through the meta-object protocol is slower.
- Prefer `StringBuilder` or `join` over `+=` string building in loops.
- Prefer `each` and `collect` on suitably sized collections, and plain loops in measured hot paths.
- Prefer Gradle configuration avoidance (`tasks.register` over `tasks.create`) and the build and configuration caches, because they cut build time.

## Workloads

- Build scripts: keep configuration-time work minimal; declare task inputs and outputs for up-to-date checks.
- Jenkins: move logic out of pipeline scripts into shared libraries or shell scripts that can be tested.

## Tooling

- CodeNarc (or `npm-groovy-lint`)
- Tests: Spock or JUnit 5
- Gradle builds: `--scan` or build profiles to find slow tasks
