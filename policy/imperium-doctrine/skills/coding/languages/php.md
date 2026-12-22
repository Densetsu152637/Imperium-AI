# Language guide: PHP

Role: shared. Lane: core. Load when: writing or reviewing PHP code.

## Paradigm

- Object-oriented with typed, small classes and dependency injection; immutable value objects (`readonly` properties and classes, PHP 8.1 and 8.2), enums for closed sets, and pure functions for transformations.

## Conventions

- Follow PSR-12 or its successor PER Coding Style, PSR-4 autoloading via Composer, and PSR interfaces (PSR-3 logging, PSR-7 and PSR-15 HTTP) where relevant.
- `declare(strict_types=1);` at the top of every file; typed properties, parameters and return types everywhere.
- Format with PHP-CS-Fixer or PHP_CodeSniffer; static analysis with PHPStan (aim for a high level, up to `max`) or Psalm.
- Errors: exceptions with specific classes; never suppress errors with `@`; convert warnings to exceptions in frameworks that support it.
- Layout: `src/` with namespaces matching directories, `tests/` with PHPUnit or Pest.

## Safety

- SQL: prepared statements with PDO or the ORM; never concatenate input.
- Output: escape HTML with the template engine's auto-escaping or `htmlspecialchars`; never `echo` raw input.
- Never `unserialize` untrusted data (object injection); use JSON. Avoid `eval`, `extract` and variable variables.
- Loose comparison (`==`) has surprising juggling; use `===`.
- File includes: never include paths built from input.

## Performance

- Prefer OPcache enabled in production (with preloading where useful), because it removes parse and compile time per request.
- Prefer generators (`yield`) over building large arrays when iterating big datasets, because memory stays constant.
- Prefer `isset($map[$key])` or `array_key_exists` over `in_array` for repeated lookups; build a flipped array once.
- Prefer `implode` over repeated `.=` in very large loops only where measured; `.=` is efficient for moderate building.
- Prefer eager loading in the ORM (Eloquent `with`, Doctrine fetch joins) over N+1 queries.
- Prefer native functions (`array_map`, `str_contains`, `array_column`) over hand-written loops for common operations.
- Prefer caching computed data (APCu, Redis) with explicit expiry over recomputing per request.

## Workloads

- Web requests: avoid work per request that can be cached; queue slow jobs (Laravel queues, Symfony Messenger); stream large downloads.
- Long-running workers (Swoole, RoadRunner, FrankenPHP): reset state between requests and avoid static caches that grow without bound.
- CLI batch jobs: chunked queries (`chunk`, `lazy`, iterating results) and periodic memory checks.

## Tooling

- `php-cs-fixer fix --dry-run --diff` or `phpcs`
- `phpstan analyse` (or `psalm`)
- `phpunit` (or `pest`)
- `composer audit` for dependency vulnerabilities
- Profiling: Xdebug profiler, Blackfire, or SPX
