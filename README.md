# sqlrender-rs

A Rust replacement for [OHDSI SqlRender](https://github.com/OHDSI/SqlRender): it renders
parameterized OHDSI SQL and translates it from SQL Server T-SQL to other dialects. Translation
is a sqlglot-style AST transpiler built on [polyglot-sql](https://crates.io/crates/polyglot-sql),
not SqlRender's regex replacement patterns.

- `crates/sqlrender-core`: the library (`render`, `split_sql`, `translate`, `transpile`).
- `crates/sqlrender-cli`: a command-line front end.

## Status (milestone 2)

Translation targets: `duckdb`, `trexdb` (translated exactly like `duckdb`), `postgresql`,
`sql server`, `pdw`, `synapse`, `sqlite`, `sqlite extended`, `redshift`, `snowflake`,
`oracle`, `spark`, `bigquery`, `hive`, `impala`, `netezza` and `iris`: every SqlRender
dialect.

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
| snowflake | 26 / 36 | 56 / 62 |
| oracle | 66 / 84 | 82 / 100 |
| spark | 44 / 83 | 41 / 50 |
| bigquery | 62 / 89 | 65 / 92 |
| hive | 25 / 89 | 58 / 77 |
| impala | 29 / 38 | 63 / 66 |
| netezza | 28 / 36 | 68 / 72 |
| iris | 28 / 41 | 31 / 62 |
| **total** | **547 / 890** | **917 / 1146** |

Both SqlRender suites are recorded from SqlRender 1.20.0 (commit `0a35655`, `main` and
`develop`). That release has no `trexdb` dialect, so it was recorded with the `trexdb` dialect
added on top, uncommitted, as in SqlRender's `trexdb` branch: the `duckdb` rows of
`replacementPatterns.csv` copied as `trexdb` rows, `trexdb` in `supportedDialects.csv`, and
`tests/testthat/test-translate-trexdb.R`. Every other case is the same as without it.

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
`deliberate difference:` (the recorded SqlRender output is wrong and we write a correct one;
two on bigquery, both run on the BigQuery emulator, and three on hive, run on Hive 4.0).
Nearly all are accepted differences or invalid input. Only `upstream:` counts
toward the gate: at most 5% of each supported target's cases in each suite (the golden tests
check it).

Oracle's `DATEDIFF(hour | minute | second)` is SqlRender 1.20.0's rule (OHDSI/SqlRender PR
#414), SQL Server's boundary count, e.g.
`ROUND((TRUNC(CAST(e AS DATE), 'HH24') - TRUNC(CAST(s AS DATE), 'HH24')) * 24)`, checked on
Oracle against SQL Server (`fixtures/exec/datediff_time_units.sql`). We also write it for the
abbreviations (`hh`, `mi`, `n`, `ss`, `s`), which SqlRender keeps as written.

`fixtures/sqlglot/known_failures.toml` lists where polyglot's output differs from sqlglot's.
Translated SQL is also executed on DuckDB, PostgreSQL, SQLite, SQL Server, Oracle, the
BigQuery emulator (`ghcr.io/goccy/bigquery-emulator`) and InterSystems IRIS Community
(`intersystems/iris-community`, through the `iris session` terminal, in a container), and,
nightly, on Spark with Delta Lake (`spark-sql` in a container) and on Hive 4.0 (HiveServer2
through `beeline`, in a container).
Impala has no execution tier: a working Impala needs Apache Impala's multi-container quickstart
(statestore, catalog and impalad on a Hive metastore and shared storage), which is more than a
test job should start. Impala's translation is checked by the golden suites and unit tests
only, and a
behaviour beyond SqlRender's on Impala rests on Impala's documented grammar, not on a run.
Netezza has no execution tier either: there is no Netezza image a test job could start (IBM
Netezza Performance Server is a proprietary appliance and cloud service). Netezza's
translation is checked by the golden suites and unit tests only, and a behaviour beyond
SqlRender's on Netezza rests on Netezza's documented grammar or on what the T-SQL means
(a `#` temp table stays temporary), not on a run.

polyglot-sql is built from a patch-queue fork (`[patch.crates-io]` in `Cargo.toml`) that
carries fixes not yet released upstream.

## Development

```sh
cargo test -j 2 --workspace
make fixtures   # re-record fixtures (needs R with SqlRender, and Python)
```
