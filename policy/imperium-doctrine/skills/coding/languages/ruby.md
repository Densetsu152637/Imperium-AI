# Language guide: Ruby

Role: shared. Lane: core. Load when: writing or reviewing Ruby or Rails code.

## Paradigm

- Object-oriented with functional collection processing: small objects with clear responsibilities, `Enumerable` chains (`map`, `select`, `reduce`) for transformations, frozen value objects (`Data.define` in Ruby 3.2+) for records.

## Conventions

- Follow the community Ruby Style Guide: `snake_case` methods and variables, `CamelCase` classes and modules, `SCREAMING_SNAKE_CASE` constants, predicate methods ending in `?`, dangerous variants in `!`.
- Lint and format with RuboCop (or Standard), with `rubocop-performance` and framework plugins (`rubocop-rails`, `rubocop-rspec`); add `# frozen_string_literal: true` per file where the project uses it.
- Optional typing with Sorbet or RBS plus Steep where the project adopts it.
- Errors: raise `StandardError` subclasses; rescue specific classes, never bare `rescue Exception`; use `ensure` or block forms (`File.open { }`) for cleanup.
- Rails: thin controllers, models for persistence rules, service or query objects for complex logic.

## Safety

- Never interpolate input into SQL (`where("name = '#{x}'")`); use placeholders or hash conditions.
- Mass assignment: use strong parameters. Never call `eval`, `send` or `constantize` on untrusted input.
- `Marshal.load` and `YAML.load` on untrusted data execute code; use `YAML.safe_load` and JSON.
- Monkey patching core classes leaks across the program; prefer refinements or wrappers.

## Performance

- Prefer eager loading (`includes`, `preload`) over N+1 association queries, because each lazy load is a round trip.
- Prefer `find_each` or `in_batches` over `all.each` for large tables, because memory stays bounded.
- Prefer `pluck` and `select` of needed columns over loading full models for simple values.
- Prefer `<<` on a mutable string or `Array#join` over `+=` string building.
- Prefer `Set` or `Hash` lookups over `Array#include?` for repeated membership checks.
- Prefer `each_with_object` or a single `reduce` over chains that build several intermediate arrays on large collections; `lazy` for partly consumed chains.
- Prefer enabling YJIT (`RUBY_YJIT_ENABLE=1` or `--yjit`) for long-running processes, measured.
- Prefer frozen string literals, because they cut allocations of repeated literals.

## Workloads

- Rails requests: caching (fragment, low-level with expiry), background jobs (Sidekiq or Active Job) for slow work, database indexes for every foreign key and frequent filter.
- Scripts and data processing: stream files with `File.foreach`; use `CSV.foreach` rather than `CSV.read` for large files.

## Tooling

- `rubocop` (or `standardrb`)
- Tests: RSpec or Minitest
- Security: Brakeman (Rails), `bundler-audit`
- Profiling: stackprof, ruby-prof, rack-mini-profiler; benchmark-ips for micro-benchmarks; the Bullet gem to detect N+1 queries
