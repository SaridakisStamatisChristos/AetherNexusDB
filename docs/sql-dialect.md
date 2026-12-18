# SQL dialect (`nexus-sql`, Campaign G)

PostgreSQL-flavoured, deliberately small and strict. Anything not listed is rejected with a
stable error code (usually `0A000 FeatureNotSupported` or `42601 Syntax`), never guessed.

## Status and scope
- Tables live in memory in `nexus_sql::Database`. **Not durable yet.** Wiring the catalog
  and rows onto the paged store (`nexus-storage::paged`) is the next integration step.
- Row-at-a-time reference executor. It is the correctness oracle for the later batch and
  vectorized executor (Campaign I), not the fast path.
- Each statement is atomic: all results and constraint checks are computed before any table
  changes. Multi-statement transactions (BEGIN/COMMIT) are not supported yet (Campaign D/E).

## Types
`INTEGER` (i64; aliases INT, BIGINT, INT8), `REAL` (finite f64; aliases DOUBLE [PRECISION],
FLOAT, FLOAT8), `TEXT` (VARCHAR), `BOOLEAN` (BOOL). REAL is always finite: overflow raises
`22003`, division by zero `22012`; NaN and infinity cannot be stored, cast or bound.

Implicit coercion: only INTEGER -> REAL (arithmetic, comparison, assignment, CASE/COALESCE
branches, parameters). Everything else needs `CAST`. Text never converts to a number
implicitly. INTEGER -> REAL loses precision above 2^53.

CAST: anything <-> TEXT, INTEGER <-> REAL (REAL -> INTEGER rounds half away from zero, range
checked), INTEGER <-> BOOLEAN. Bad text raises `22P02`.

## Statements
- `CREATE TABLE [IF NOT EXISTS] t (col type [NOT NULL] [NULL] [PRIMARY KEY] [UNIQUE], ...,
  [PRIMARY KEY (cols)], [UNIQUE (cols)])`. One primary key; its columns become NOT NULL.
- `DROP TABLE [IF EXISTS] t`
- `INSERT INTO t [(cols)] VALUES (...), (...)`; omitted columns are NULL (no DEFAULT).
- `UPDATE t SET c = e, ... [WHERE p]`; every SET expression sees the old row; uniqueness is
  checked on the final state, so key swaps are legal.
- `DELETE FROM t [WHERE p]`
- `SELECT [DISTINCT] items FROM t [alias] {[INNER] JOIN | LEFT [OUTER] JOIN ... ON p |
  CROSS JOIN | ,} [WHERE] [GROUP BY] [HAVING] [ORDER BY e [ASC|DESC] [NULLS FIRST|LAST]]
  [LIMIT n] [OFFSET n]`; `SELECT` without FROM is allowed.

## Expressions
Literals, `$n` parameters, column refs (`t.c`), `+ - * / %` (`%` INTEGER only; integer
division truncates toward zero; overflow raises `22003`), `||` (TEXT only), comparisons
(do not chain), `AND OR NOT`, `IS [NOT] NULL`, `[NOT] BETWEEN`, `[NOT] IN (list)`,
`[NOT] LIKE` (case-sensitive; `%`, `_`; no ESCAPE), `CASE` (simple and searched), `CAST`.
Functions: `abs length upper lower coalesce`. Aggregates: `count(*) count sum avg min max`,
each with optional `DISTINCT`. SUM(INTEGER) is INTEGER and raises on overflow; AVG is REAL.

## NULL semantics
Three-valued logic throughout. WHERE, HAVING and ON keep only TRUE. `AND` short-circuits
on a FALSE left side, so an error in its right side is not raised in that case. NULLs group
together and are one value for DISTINCT, but are distinct from each other for UNIQUE.
Default ordering is NULLS LAST for ASC and NULLS FIRST for DESC.

## Parameters (G5)
`prepare` infers each `$n` type from the first context that fixes it; a parameter with no
such context, or a gap in numbering, is `42P18`. `execute_prepared` checks count (`08P01`)
and types (`22023`; INTEGER is accepted for REAL). A prepared statement is re-bound on each
execution; if a catalog change would alter its parameter types it is refused (`0A000`).
Plain `execute` refuses parameters (`42P02`).

## Limits
Statement <= 1 MiB, <= 100,000 tokens, expression nesting <= 64 (`54001`). The deepest
accepted input of every recursive shape is tested to parse, bind and evaluate within 1 MiB
of stack in a debug build.

## Not supported (rejected explicitly)
Subqueries, CTEs, set operations, RIGHT/FULL/NATURAL/USING joins, window functions,
DEFAULT, CHECK, foreign keys, indexes, ALTER, transactions, ESCAPE, INSERT ... SELECT,
RETURNING, dates/times, decimals, blobs.

## Known differences from SQLite (and why tests avoid them)
SQLite coerces types freely, returns NULL on division by zero, converts integer overflow to
REAL, has case-insensitive ASCII LIKE, sorts NULLs first for ASC, and reads `GROUP BY 3`
as a column position. The differential test confines itself to the subset where both
engines must agree; everything outside it is covered by targeted tests instead.
