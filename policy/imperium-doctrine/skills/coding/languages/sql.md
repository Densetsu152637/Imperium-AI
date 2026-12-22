# Language guide: SQL

Role: shared. Lane: core. Load when: writing or reviewing SQL queries, schemas, migrations or stored procedures.

## Paradigm

- Declarative, set-based queries with explicit joins, constraints and transactions, per the [language defaults](${CLAUDE_PLUGIN_ROOT}/skills/coding/conventions.md#language-defaults). Express the result set, not a row-by-row procedure; avoid cursors and loops where a set operation works.

## Conventions

- Keywords in one consistent case (upper case is common), `snake_case` identifiers, singular or plural table names consistently per the schema; explicit column lists; table aliases that read as names.
- Format and lint with SQLFluff configured for the dialect (`ansi`, `postgres`, `mysql`, `tsql`, `bigquery`, `snowflake`, `sqlite` and others).
- Explicit `JOIN ... ON` syntax, never comma joins; qualify columns in multi-table queries.
- Constraints in the schema: primary keys, foreign keys, `NOT NULL`, `CHECK` and unique constraints; the database enforces invariants, not only the application.
- Migrations: versioned, forward-only scripts in the project's migration tool; each one reviewable and reversible by a follow-up migration.

## Safety

- Always bind parameters; never build SQL by concatenating untrusted input. Identifiers that must vary come from an allow-list.
- `NULL` semantics: `= NULL` is never true (use `IS NULL`); `NOT IN` with a `NULL` in the subquery returns no rows (use `NOT EXISTS`).
- `UPDATE` and `DELETE` without a `WHERE` clause affect every row; review them explicitly.
- Long transactions hold locks and bloat logs; keep them short. Choose isolation levels deliberately and handle serialisation failures with retries.
- Schema changes on large tables can lock them; use the engine's online or concurrent options.

## Performance

- Prefer sargable predicates (`created_at >= :start`) over functions on indexed columns (`DATE(created_at) = :day`), because the index can then be used.
- Prefer indexes matching filter, join and sort columns (composite indexes with equality-filtered columns first, then range and sort columns), and covering indexes for hot reads; drop unused indexes that slow writes.
- Prefer selecting needed columns over `SELECT *`, because it reduces I/O and enables index-only scans.
- Prefer keyset (seek) pagination over large `OFFSET`, because offset scans and discards rows.
- Prefer `EXISTS` over `COUNT(*) > 0` for existence checks, and `UNION ALL` over `UNION` when duplicates are impossible or acceptable (no sort or hash step).
- Prefer set-based `INSERT ... SELECT`, multi-row `VALUES` or bulk loaders over row-by-row inserts.
- Prefer one query with a join or `IN` list over N+1 queries from the application.
- Prefer window functions over self-joins and correlated subqueries for running totals and rankings.
- Prefer reading the plan (`EXPLAIN`, `EXPLAIN ANALYZE`, or the engine's plan viewer) before and after a change.

## Workloads

- OLTP: short transactions, narrow indexes, avoid hot-row contention (counters, sequences) with sharding or batching.
- Reporting and analytics: pre-aggregate with materialised views or summary tables refreshed on a schedule; partition large fact tables by time.
- ETL: bulk load into staging, then set-based merge; disable or defer non-essential indexes during large loads only where safe.

### Dialect notes

- PostgreSQL: `INSERT ... ON CONFLICT` for upserts, `RETURNING`, `jsonb` with GIN indexes, `CREATE INDEX CONCURRENTLY`, `COPY` for bulk loads; since version 12, non-recursive, side-effect-free CTEs referenced once are inlined unless marked `MATERIALIZED`.
- MySQL and MariaDB: InnoDB clusters rows by primary key, so keep it short and increasing; `INSERT ... ON DUPLICATE KEY UPDATE`; beware implicit type conversion in comparisons, which disables indexes.
- SQL Server (T-SQL): `SET NOCOUNT ON` in procedures, `OFFSET ... FETCH` for paging, avoid `NOLOCK` as a performance fix (it reads uncommitted and inconsistent data), review `MERGE` for concurrency issues, watch parameter sniffing.
- SQLite: enable WAL mode for concurrent readers, wrap bulk writes in one transaction, enforce foreign keys with `PRAGMA foreign_keys = ON`, remember dynamic type affinity.
- Oracle: bind variables for plan reuse, `MERGE` for upserts, `FETCH FIRST n ROWS ONLY` for limits.
- BigQuery and Snowflake: cost and speed follow bytes scanned; filter on partition and clustering columns, select only needed columns, avoid `SELECT *`.

## Tooling

- `sqlfluff lint --dialect <dialect>` and `sqlfluff format`
- Migration linters where available (for example Squawk for PostgreSQL)
- Tests: pgTAP (PostgreSQL), tSQLt (SQL Server), or integration tests against a real engine in CI
- Plans and statistics: `EXPLAIN (ANALYZE, BUFFERS)` in PostgreSQL, `pg_stat_statements`, MySQL slow query log, SQL Server Query Store
