# Pattern guides

Role: shared. Lane: core. Load when: designing, implementing or reviewing the structure of non-trivial code.

Load under the [coding standards loading rule](${CLAUDE_PLUGIN_ROOT}/skills/coding/SKILL.md#apply-these-rules) when designing, implementing, or reviewing the structure of non-trivial code. Existing project/framework conventions win; the [language defaults](${CLAUDE_PLUGIN_ROOT}/skills/coding/conventions.md#language-defaults) give each language's default paradigm. Pair [function and class structure](${CLAUDE_PLUGIN_ROOT}/skills/coding/patterns/structure.md) with the paradigm guide that fits the code; mixed code (for example an object-oriented shell around a data-oriented core) uses each guide for its part.

| Guide | Use for | Languages linked |
| ----- | ------- | ---------------- |
| [Function and class structure](${CLAUDE_PLUGIN_ROOT}/skills/coding/patterns/structure.md) | Function reuse; function, class, and module structure in every paradigm | All |
| [Object-oriented](${CLAUDE_PLUGIN_ROOT}/skills/coding/patterns/object-oriented.md) | Entities with identity or lifecycle, substitution points, classic design patterns | Java, C#, Kotlin, TypeScript, Python, C++ |
| [Data-oriented](${CLAUDE_PLUGIN_ROOT}/skills/coding/patterns/data-oriented.md) | Hot loops over many similar items, engines and simulation, batch processing | C, C++, Rust, C# (Unity DOTS), Java |
| [Functional](${CLAUDE_PLUGIN_ROOT}/skills/coding/patterns/functional.md) | Business rules, data transformation, parsing and validation | Haskell, TypeScript, Rust, Python, Java |
| [Process ownership](rust-processes.md) | Child processes and pipelines: who waits, who terminates, arguments, stream draining, parent-chain identity | Rust |
| [Rust failure semantics and tests](./rust-errors-and-tests.md) | Error meanings, exit codes, batch partial success, test isolation and oracles | Rust |
| [Concurrency and I/O](rust-concurrency-io.md) | Bounded queues, cancellation, ordering, bounded buffering, byte fidelity | All |
| [Rust file system](rust-filesystem.md) | File identity, links and junctions, open-then-verify, temporary files and atomic replace | Rust |

Load only the language sections for the code at hand. Per-language conventions, safety, performance and tooling are in the [language guides](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/README.md); for a language without a guide, use its official style guide or the [Google style guides](https://google.github.io/styleguide/) when the project sets none. Add a guide only for a recurring pattern family, and a language section only where that language is commonly used with the pattern.
