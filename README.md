# sqlrender-rs

A Rust replacement for [OHDSI SqlRender](https://github.com/OHDSI/SqlRender): it renders
parameterized OHDSI SQL and translates it from SQL Server T-SQL to other dialects. Translation
is a sqlglot-style AST transpiler built on [polyglot-sql](https://crates.io/crates/polyglot-sql),
not SqlRender's regex replacement patterns.

- `crates/sqlrender-core`: the library (`render`, `split_sql`, `translate`, `transpile`).
- `crates/sqlrender-cli`: a command-line front end.

## Status (milestone 2)

Translation targets: `duckdb`, `trexdb` (translated exactly like `duckdb`), `postgresql`,
`sql server`, `pdw`, `synapse`, `sqlite`, `sqlite extended`, `redshift`, `snowflake` and
`oracle`.

Translation is checked by three golden suites. Two of them are per target (counts: cases
whose output matches exactly, up to SqlRender's whitespace rules); the third, sqlglot's pairs,
is summarised below the table:

| target | SqlRender test suite (`translate.json`) | pattern corpus (`patterns.json`) |
|---|---|---|
| duckdb | 34 / 47 | 62 / 78 |
| trexdb | 1 / 1 | 62 / 78 |
| postgresql | 31 / 45 | 58 / 74 |
| sql server | 6 / 6 | 16 / 31 |
| pdw | 14 / 27 | 14 / 29 |
| synapse | 6 / 7 | 14 / 29 |
| sqlite | 41 / 53 | 76 / 77 |
| sqlite extended | 16 / 21 | 33 / 33 |
| redshift | 90 / 187 | 118 / 136 |
| snowflake | 21 / 31 | 44 / 50 |
| oracle | 63 / 84 | 79 / 100 |
| **total** | **323 / 509** | **576 / 715** |

- `fixtures/sqlrender/translate.json`: SqlRender's own R test suite, recorded through SqlRender.
- `fixtures/sqlrender/patterns.json`: one case per instantiable row of SqlRender's rule set
  (`inst/csv/replacementPatterns.csv`), recorded through SqlRender. It samples the rules, it
  does not cover them all: rows that are fragments, markers or regex-only could not be
  instantiated, and each row is exercised with one input. SQL that relies on a rule outside the
  sample may still translate differently from SqlRender, or fail.
- `fixtures/sqlglot/tsql_vectors.json`: sqlglot's own T-SQL transpilation tests (v30.27.0),
  replayed through `transpile`; 926 of the 1115 pairs in the blocking scope match.

Every case that does not match is listed with its reason. In
`fixtures/sqlrender/known_failures.toml` each reason has one of four kinds: `upstream:` (our
output is wrong or missing), `invalid input:` (the fixture is not valid SQL), `accepted
difference:` (the same statement, spelled differently: keyword case, whitespace, quoting) and
`deliberate difference:` (the recorded SqlRender output is wrong and we write a correct one).
Nearly all are accepted differences or invalid input. Only `upstream:` counts toward the gate:
at most 5% of each supported target's cases in each suite (the golden tests check it).

The deliberate differences are Oracle's `DATEDIFF(hour | minute | second)`. SqlRender `main`,
which recorded the fixtures, writes `EXTRACT(HOUR FROM (e - s))`, which reads one field of the
interval (30 hours apart gives 6) and fails on `DATE`s. We write SqlRender `develop`'s fix
(OHDSI/SqlRender PR #414), SQL Server's boundary count, e.g.
`ROUND((TRUNC(CAST(e AS DATE), 'HH24') - TRUNC(CAST(s AS DATE), 'HH24')) * 24)`, also for the
abbreviations, checked on Oracle against SQL Server (`fixtures/exec/datediff_time_units.sql`).

`fixtures/sqlglot/known_failures.toml` lists where polyglot's output differs from sqlglot's.
Translated SQL is also executed on DuckDB, PostgreSQL, SQLite, SQL Server and Oracle.

polyglot-sql is built from a patch-queue fork (`[patch.crates-io]` in `Cargo.toml`) that
carries fixes not yet released upstream.

## Development

```sh
cargo test -j 2 --workspace
make fixtures   # re-record fixtures (needs R with SqlRender, and Python)
```
