# sqlrender-rs

A Rust replacement for [OHDSI SqlRender](https://github.com/OHDSI/SqlRender): it renders
parameterized OHDSI SQL and translates it from SQL Server T-SQL to other dialects. Translation
is a sqlglot-style AST transpiler built on [polyglot-sql](https://crates.io/crates/polyglot-sql),
not SqlRender's regex replacement patterns.

- `crates/sqlrender-core`: the library (`render`, `split_sql`, `translate`, `transpile`).
- `crates/sqlrender-cli`: a command-line front end.
- `crates/sqlrender-jni` and `bindings/java`: the Java binding, a jar with the `org.ohdsi.sql` API.
- `bindings/r`: the R binding, the package `SqlRenderRs`.
- `bindings/wasm`: the WebAssembly binding for Deno and Node (`translate`, `translateFrom`).

## Status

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
| spark | 44 / 83 | 42 / 50 |
| bigquery | 62 / 89 | 65 / 92 |
| hive | 25 / 89 | 58 / 77 |
| impala | 29 / 38 | 63 / 66 |
| netezza | 28 / 36 | 68 / 72 |
| iris | 28 / 41 | 31 / 62 |
| **total** | **547 / 890** | **918 / 1146** |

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

See [Where output differs from SqlRender](#where-output-differs-from-sqlrender) for every
place the translation is not SqlRender's on purpose.

`fixtures/sqlglot/known_failures.toml` lists where polyglot's output differs from sqlglot's.
Translated SQL is also executed against real databases, per target (`.github/workflows/db-exec.yml`
and `db-exec-nightly.yml`):

| target | executed on | when |
|---|---|---|
| duckdb, trexdb | DuckDB (embedded; trexdb translates like duckdb) | every test run (`cargo test --workspace`) |
| sqlite, sqlite extended | SQLite (embedded; the date scripts are ignored on `sqlite extended`, where SqlRender has no date rules, and `DATEDIFF(month)` on `sqlite`) | every test run |
| postgresql | PostgreSQL 16 | each pull request |
| sql server | SQL Server 2022 | each pull request |
| oracle | Oracle Free (`gvenzl/oracle-free:slim`) | each pull request |
| bigquery | BigQuery emulator (`ghcr.io/goccy/bigquery-emulator`) | each pull request |
| iris | InterSystems IRIS Community (`intersystems/iris-community`, through `iris session`, in a container) | each pull request |
| spark | Spark with Delta Lake (`spark-sql`, in a container) | nightly |
| hive | Hive 4.0 (HiveServer2 through `beeline`, in a container) | nightly |
| impala, netezza, redshift, snowflake, pdw, synapse | none | checked by the golden suites and unit tests only |

The targets with no execution tier have no image a test job can start, or are cloud services:
Impala needs Apache Impala's multi-container quickstart (statestore, catalog and impalad on a
Hive metastore and shared storage); IBM Netezza Performance Server is a proprietary appliance
and cloud service; Redshift, Snowflake, PDW and Synapse are cloud or appliance products. A behaviour beyond
SqlRender's on Impala or Netezza rests on the target's documented grammar or on what the T-SQL
means (a `#` temp table stays temporary), not on a run.

SqlRender's `sparkHandleInsert` is out of scope: it inspects the target table through a live
connection, which is a DatabaseConnector concern, so `translate` never calls it.

polyglot-sql is built from a patch-queue fork (`[patch.crates-io]` in `Cargo.toml`) that
carries fixes not yet released upstream.

## HANA input

`translate_from(sql, source, target, &opts)` reads `source`, the name of an engine with a source
side (`"sql server"`, `"hana"`, `"duckdb"`, `"postgresql"` or `"oracle"`): `"sql server"` is
OHDSI SQL, exactly as `translate` reads it; `"hana"` is SAP HANA SQL as Data2Evidence writes it,
parsed by polyglot's HANA dialect and written for the target without SqlRender's rules; the
others translate in `Exact` mode only (`translate_between`, with the target's catalog). HANA is
read for `postgresql`, `duckdb` and `trexdb` (where `capabilities(Engine::Hana, t).preserving`
is `Support::Verified`), whose mappings are checked against HANA Express. Every other
target, and every HANA construct without a verified mapping (also `MERGE` and `UPDATE … FROM`),
is `TranslateError::Unsupported { construct, target }`, never passed through.
`transpile(sql, "hana", write)` reads HANA the same way; HANA as `write` is unsupported.

`TranslateOptions` carries what HANA input needs and `translate` ignores:
`with_schema_placeholder(name, value)` for `$$NAME$$` schema placeholders,
`with_param_style(ParamStyle::Question | ParamStyle::Dollar)` for how `?` parameters are written,
`with_param_types([ParamType::Text | Number | Date | Timestamp | Binary])` (a date or timestamp
parameter is cast, a binary one never) and `with_upsert_key(table, columns)` for
`UPSERT … WITH PRIMARY KEY`, which becomes `INSERT … ON CONFLICT`.

The module docs of `crates/sqlrender-core/src/ast/hana_dialect.rs` list where the result can
still differ from HANA; `fixtures/hana/README.md` describes the D2E corpus and the HANA ground
truth it is compared with.

## DuckDB to HANA

`translate_duckdb_to_hana(sql, catalog_alias, default_schema, &catalog)` writes a DuckDB
query over an attached HANA catalog as one HANA statement, for pushdown. It is
`TranslateError::Unsupported` for anything it cannot prove returns the same rows as DuckDB.
`translate_duckdb_to_hana_with_params(…, &types)` also takes `$n` parameters of DuckDB type
`VARCHAR` or an integer type: the statement has a `?` for each, `binds` names the parameter each
`?` binds, and `admits` says whether given values may run on HANA. Call `admits` on every
execution, before binding, and run that execution on DuckDB when it says no.
A consumer that needs only this can build without the OHDSI translation and its dialects:

```toml
sqlrender-core = { git = "https://github.com/p-hoffmann/sqlrender-rs", default-features = false, features = ["duckdb-to-hana"] }
```

`duckdb-to-hana` is `engine-duckdb`, `engine-hana` and `exact`. Each engine has a feature
(`engine-duckdb`, `engine-hana`, `engine-postgresql`, `engine-tsql`, `engine-oracle`) that builds
its polyglot dialect, its semantics and its `Exact` pairs with the other engines built; `exact`
builds `Exact` mode, and `sqlrender` turns every engine on.

## WebAssembly

`bindings/wasm` builds `sqlrender-core` for Deno and Node: `translate(sql, target, options?)`
and `translateFrom(sql, source, target, options?)` throw `SqlRenderError` with a `kind` (and
`construct` for an unsupported HANA construct). Nesting is limited, because WebAssembly runs on
the host's call stack; see `bindings/wasm/README.md`.

## R and Java bindings

Both bindings translate through `sqlrender-core`. Download the jar and R source tarball
from [GitHub Releases](https://github.com/p-hoffmann/sqlrender-rs/releases). See [Releases](#releases) for versioning and checksums.

**R.** The package `SqlRenderRs` exports SqlRender's functions with the same names, arguments
and defaults. Building it needs a Rust toolchain (rustc 1.93 or newer, and cargo). Install the
source tarball attached to a GitHub Release: its crates are vendored, so it builds offline.

```r
install.packages("SqlRenderRs_<version>.tar.gz", repos = NULL, type = "source")
```

From git, the package must be installed in place, because it builds `crates/sqlrender-core` from
the repository by a relative path. A package tarball built from `bindings/r` alone (what
`remotes::install_github` does by default) does not contain that crate, and its install stops
with "sqlrender-core not found". Either skip that build step, or install from a clone:

```r
remotes::install_github("p-hoffmann/sqlrender-rs", subdir = "bindings/r", build = FALSE)
```

```sh
git clone https://github.com/p-hoffmann/sqlrender-rs && R CMD INSTALL sqlrender-rs/bindings/r
```

To migrate, replace `SqlRender::` with `SqlRenderRs::`, or call `library(SqlRenderRs)` before
code that calls the functions unqualified.

The `hades` workflow runs the test suites of the OHDSI HADES packages DatabaseConnector,
FeatureExtraction, CohortGenerator, Achilles and DataQualityDashboard (the CRAN releases, with
the tests of each release) against PostgreSQL and SQL Server holding Eunomia's GiBleed data in
CDM 5.4 tables (`tools/hades/load_cdm.R`); their SQLite and DuckDB tests run too. Each suite
runs twice: with CRAN's SqlRender, and with `tools/hades/SqlRender`, a package named SqlRender
that exports SqlRender 1.20.0's functions and forwards them to SqlRenderRs (`sparkHandleInsert`
and `launchSqlRenderDeveloper` stop with an error). Achilles and DataQualityDashboard log
failing SQL and carry on, so `tools/hades/patches` adds a test to each that fails on any
analysis or check whose SQL failed (DataQualityDashboard's runs every check on both databases).
Every test that passes with SqlRender must pass with SqlRenderRs (`tools/hades/compare.py`;
`tools/hades/allow-list.txt` lists the exceptions and why). To run it locally (Docker, R with
Java, Python 3; use a scratch R library, as it installs CRAN packages):

```sh
export R_LIBS_USER=/tmp/hades/lib DATABASECONNECTOR_JAR_FOLDER=/tmp/hades/jdbc DONT_DOWNLOAD_JDBC_DRIVERS=TRUE
src=/tmp/hades/DatabaseConnector   # the package source at its release tag, v8.0.0
Rscript tools/hades/install.R $R_LIBS_USER DatabaseConnector 8.0.0 $src
mkdir -p $DATABASECONNECTOR_JAR_FOLDER
Rscript -e 'for (d in c("postgresql", "sql server")) DatabaseConnector::downloadJdbcDrivers(d)'
tools/hades/db.sh start && (. tools/hades/env.sh && Rscript tools/hades/load_cdm.R)
HADES_VARIANT=stock tools/hades/run.sh DatabaseConnector $src out/DatabaseConnector/stock
R CMD INSTALL -l /tmp/hades/ours bindings/r
R_LIBS=/tmp/hades/ours R CMD INSTALL -l /tmp/hades/ours tools/hades/SqlRender
R_LIBS=/tmp/hades/ours HADES_VARIANT=ours tools/hades/run.sh DatabaseConnector $src out/DatabaseConnector/ours
python3 tools/hades/compare.py out tools/hades/allow-list.txt
tools/hades/db.sh stop
```

**Java.** The jar `sqlrender-rs-<version>.jar` (Maven coordinates
`io.github.p-hoffmann:sqlrender-rs`) replaces the SqlRender jar on the classpath, also in
OHDSI WebAPI. It has the public static methods and fields of SqlRender 1.20.0's
`org.ohdsi.sql.SqlTranslate`, `SqlRender`, `SqlSplit`, `BigQuerySparkTranslate` and
`StringUtils` (with its public nested class `StringUtils.Token`), and carries the native
library for linux-x86_64, linux-aarch64 (glibc 2.35 or newer), macos-aarch64 and
windows-x86_64. It runs on Java 8 or newer.

`BigQuerySparkTranslate.sparkHandleInsert` rewrites each `INSERT INTO t (columns) …` of Spark
SQL to name every column of `t` (Spark rejects an insert into a Delta table that does not). As
in SqlRender, it reads the columns with `show columns in <t>` over the given JDBC connection and
leaves a statement unchanged if that query fails; the rewrite itself is done by the core
(`sqlrender_core::spark_handle_insert`) on the parse tree. `StringUtils` is plain Java.

The `webapi` workflow runs WebAPI 2.15 and 3.0 with this jar in place of SqlRender's against the
Broadsea demo database (Eunomia), and requires the same results as stock WebAPI for cohort
generation and reports, incidence rates, pathways, cohort characterization, vocabulary search,
the Data Sources reports and `/sqlrender/translate`. To run it locally (Docker, Python 3):

```sh
tools/webapi/build_image.sh ohdsi/webapi:3.0.2 sqlrender-rs-<version>.jar sqlrender-rs-webapi
tools/webapi/run.sh ohdsi/webapi:3.0.2 out/stock
tools/webapi/run.sh sqlrender-rs-webapi out/sqlrender-rs
python3 tools/webapi/compare.py out/stock/results.json out/sqlrender-rs/results.json
```

**Not supported:**

- R's `sparkHandleInsert`: it inspects the target table through a live connection, which is a
  DatabaseConnector concern. (Java has it, see above.)
- `BigQuerySparkTranslate.translatebigQuery` and `translateSpark` throw
  `UnsupportedOperationException`: they are steps of SqlRender's own translation, which
  `SqlTranslate.translateSql` already applies when translating to `bigquery` and `spark`.
- Custom replacement patterns: `SqlTranslate.setReplacementPatterns`, and the `*WithPath`
  methods given a path, throw `UnsupportedOperationException`. Translation is an AST
  transpiler, so there are no pattern rows to replace. A `*WithPath` method given `null` (in
  SqlRender: the built-in patterns) translates as the method without the path.
- Source dialects other than T-SQL: the deprecated `sourceDialect` overloads throw
  `UnsupportedOperationException` for anything but `"sql server"`. A null `sourceDialect` is
  accepted as `"sql server"`. The transpiler reads T-SQL only.
- In R, `launchSqlRenderDeveloper` (a Shiny app) and `supportsJava8` (there is no Java).

Where the bindings behave differently from SqlRender is listed under
[Bindings (R and Java)](#bindings-r-and-java).

## Where output differs from SqlRender

Parity with SqlRender 1.20.0 is the rule. We go beyond it only where its output is silently
wrong (it runs and gives another result, or a `#` temp table becomes a permanent one), or where
valid OHDSI T-SQL translates to something the target rejects (a type, function, name or
statement form it does not have). Where no faithful translation exists (the input is not valid
T-SQL, or every rewrite would change what the statement means), we keep SqlRender's output, so
the same script fails in the same place; those rows say "parity, fails loudly". Impala and
Netezza, where we have no engine to check against, are held closer to parity (see their
sections). Each difference is checked on the target where there is a container for it (the
`exec_*` test named), and otherwise rests on the target's documented grammar. The module docs
of `crates/sqlrender-core/src/ast/transforms/` give the details.

One rule applies to several targets: **statements without a `;`**. SqlRender's statement rows
end in `;`, so it leaves an unterminated `SELECT … INTO`, `CREATE TABLE #t (…)`, `CREATE
INDEX` or `UPDATE STATISTICS` as written. On spark, bigquery, hive, impala, netezza and iris,
whose grammars have no `SELECT … INTO` (and which reject the other statements as written too),
that valid T-SQL would be rejected, so it gets the same translation as a terminated statement.

**Backslashes.** On spark, bigquery, impala and hive a backslash in a string literal is
doubled, in every literal: `'a\b'` → `'a\\b'`. These engines read `\` in a literal as an
escape (Spark and Hive read `'a\b'` as `a` and a backspace, BigQuery rejects `'a\q'`), so
doubling keeps the value. SqlRender doubles it only in a literal that holds a quote (spark,
bigquery, impala) or never (hive), which silently changes the value. Checked by
`exec_spark::statements`, `exec_bigquery::deliberate_differences` and
`exec_hive::differences_from_sqlrender`; on Impala by its documented grammar (string
literals: `\` escapes, `\\` is a backslash).

### spark

| Behaviour | SqlRender writes | Why | Checked by |
|---|---|---|---|
| `NVARCHAR(n)`, `NCHAR(n)`, `TEXT`, `NTEXT` → `STRING` | the type as written | rejected: Spark has none of them | `exec_spark::statements` |
| `##g` with a temp emulation schema → `<schema>.<session><session>g` | `<schema>.<session><schema>.<session>g` | rejected: Spark reads the three-part name as a catalog | `exec_spark::statements` |
| A CTE column list stays on the view the CTE becomes (`SELECT … INTO` with `WITH`) | the list dropped | every reference to those columns breaks | `spark::tests::select_into_ctes_become_views` |
| `CREATE TABLE #t (c1)` (a column without a type) | an error (`ArrayIndexOutOfBoundsException`) | parity, fails loudly: not valid T-SQL; an error, not `CAST(NULL AS )` | `spark::tests::typeless_column_is_an_error` |
| `a + b` of two string columns stays `+` (known limitation) | the same | parity: without column types a `+` of two columns cannot be told from addition. Spark 3.5 (without ANSI mode) returns `NULL`; write `CONCAT(a, b)` or cast an operand to `VARCHAR` | `spark::tests::plus_between_columns_stays_plus` |

### bigquery

| Behaviour | SqlRender writes | Why | Checked by |
|---|---|---|---|
| `GROUP BY` / `ORDER BY` ordinals: an equal select-list expression first; a bare column only for an equal expression | the first expression that contains the element: `SELECT f(a), a … GROUP BY f(a), a` → `GROUP BY 1, 1` | silently groups or orders by something else | `exec_bigquery::deliberate_differences`, `exec_bigquery::concept_labels` |
| `NVARCHAR(n)`, `NCHAR(n)`, `TEXT`, `NTEXT` → `STRING` | the type as written | rejected: BigQuery has none of them | `exec_bigquery::deliberate_differences` |
| `##g` with a temp emulation schema: the schema written once | `<schema>.<session><schema>.<session>g` | BigQuery rejects the three-part name | `exec_bigquery::deliberate_differences` |
| A chain of `+` → one `CONCAT` of every operand | a nested `CONCAT`, dropping the space before a later literal's first word | silently wrong text (`Persons aged 5to 9`) | `exec_bigquery::deliberate_differences` (`test-translate-bigquery:72`) |
| Unterminated `SELECT … INTO` translated | as written | rejected: BigQuery has no `SELECT … INTO` | `exec_bigquery::deliberate_differences` (`test-translate-bigquery:7`) |
| A clustered, nonclustered or unique index → the "does not support indexes" comment | the index as written | rejected: BigQuery has no `CREATE INDEX` | `exec_bigquery::deliberate_differences` |
| `SUBSTR(s,-(a + 1))` for `RIGHT(s, a + 1)`; `[a b]` quoted; every column named like a renamed `qN` alias renamed | `-a + 1`; the brackets; only the one after `(` | wrong result, rejected, broken reference | unit tests in `transforms/bigquery.rs` |
| A starred CTE with a column list: `WITH c (x) AS (SELECT * …)` → `SELECT * AS x` | the same | parity, fails loudly: no faithful rewrite, dropping the list would silently bind the names to other columns | `bigquery::tests::bigquery_cte_alias` |

### hive

| Behaviour | SqlRender writes | Why | Checked by |
|---|---|---|---|
| `LOG(a, b)` → `LOG(b, a)` | `LN(a, b)` | rejected | `exec_hive::differences_from_sqlrender` |
| `DATEPART(year \| month \| day, d)` → `year(d)`, … | `year(from_unixtime(unix_timestamp()))` | silently the current year (`hive:1015`–`1017`) | `exec_hive::differences_from_sqlrender` |
| String `+` → `\|\|` | `+` | silently `NULL`: Hive adds the strings as numbers (`'a' + 'b'` is `NULL`) | `exec_hive::differences_from_sqlrender` |
| `a + b` of two string columns stays `+` (known limitation) | the same | parity: without column types a `+` of two columns cannot be told from addition (the `\|\|` row needs a string literal, a cast to a string type or another concatenation on one side). Hive returns `NULL`; write `CONCAT(a, b)` | `hive::tests::concat_and_parameters` |
| `NVARCHAR(n)` / `NCHAR(n)` → `VARCHAR(n)` / `CHAR(n)`; `TEXT`, `NTEXT`, `[N]VARCHAR(MAX)` → `STRING` | the type as written | rejected | `exec_hive::differences_from_sqlrender` |
| `ALTER TABLE t ADD a INT` → `ADD COLUMNS (a INT)`, every added column's `NOT NULL` / `NULL` dropped | `ADD a INT`; `NOT NULL` dropped only for the types in its rows (kept for `DECIMAL(p, s)`, `NVARCHAR(n)`, …) | rejected (`ADD a …`, and any `NOT NULL` in `ADD COLUMNS`) | `exec_hive::differences_from_sqlrender` |
| `##g` → `g` in every statement | `g` in its `CREATE TABLE`, `##g` elsewhere | rejected | `exec_hive::differences_from_sqlrender` |
| `--HINT PARTITION(p)` partitions by the column `p`, with its type | the first column, without a type | rejected | `exec_hive::differences_from_sqlrender` |
| A CTE column list names the columns of the temp table the CTE becomes | the list dropped | wrong column names | `exec_hive::differences_from_sqlrender` |
| `RIGHT(s, a + 1)` → `SUBSTR(s, -(a + 1))`, `DATEADD(year, a + 1, d)` → `12 * (a + 1)` | `-a + 1`, `12 * a + 1` | silently wrong result | `hive::tests::functions` |
| `CREATE TABLE #t LIKE s` → `CREATE TEMPORARY TABLE t LIKE s` | a permanent `CREATE TABLE t LIKE s` | a permanent table that leaks across sessions; a temp table stays temporary, as in the other temp table rows | `hive::tests::create_table_like` |

### impala

We have no Impala engine to check against, so Impala is held closer to parity: a type,
function or `+` that Impala rejects stays as SqlRender writes it, and we go beyond SqlRender
only for silently wrong results and for statements no spelling of which runs:

| Behaviour | SqlRender writes | Why | Checked by |
|---|---|---|---|
| `NVARCHAR(10)`, `TEXT`, `VARCHAR(MAX)`, `ISNULL` kept | the same | parity, fails loudly on Impala | documented grammar |
| String `+` kept, also between two string columns | the same | parity, fails loudly on Impala (no `+` on strings) | documented grammar |
| `CREATE TABLE ##g …`, `##g` kept | the same | parity, fails loudly on Impala | documented grammar |
| Unterminated `SELECT … INTO` translated, like a terminated one | as written | rejected, and no spelling of it in OHDSI SQL runs (Impala's grammar has no `SELECT … INTO`); the output is SqlRender's own for the terminated statement | documented grammar |
| `RIGHT(s, a + 1)` → `SUBSTR(s, -(a + 1))`, `DATEADD(year, a + 1, d)` → `12 * (a + 1)` | `-a + 1`, `12 * a + 1` | silently wrong result | `impala::tests::functions` |

### netezza

We have no Netezza engine to check against either, so Netezza is held closer to parity too: we
go beyond SqlRender only where its output is silently wrong, a temp table would become
permanent, or the target's documented grammar settles the fix.

| Behaviour | SqlRender writes | Why | Checked by |
|---|---|---|---|
| Unterminated `SELECT … INTO #t`, `CREATE TABLE #t (…)`, `DROP TABLE IF EXISTS`, `SELECT TOP` translated; a temp table stays temporary | as written, `#` dropped (a permanent table) | rejected, or a permanent table that leaks across sessions | documented grammar; `netezza::tests::temp_tables_stay_temporary` |
| `--HINT DISTRIBUTE_ON_…` before `CREATE TABLE #t (…)`: `CREATE TEMP TABLE t (…) DISTRIBUTE ON …` | a permanent `CREATE TABLE t (…)` | a permanent table that leaks across sessions | `netezza::tests::temp_tables_stay_temporary` |
| `CREATE TABLE #t LIKE s` → `CREATE TEMP TABLE t (LIKE s)` (`TEMP`, as in SqlRender's other temp tables) | a permanent `CREATE TABLE t LIKE s` | a permanent table that leaks across sessions; a temp table stays temporary, as in the rows above | `netezza::tests::create_table_like` (output only: the `(LIKE s)` form is not checked against Netezza's grammar) |
| `IF OBJECT_ID('tempdb..#t', 'U') IS NULL CREATE TABLE #t (…)` → `CREATE TEMP TABLE IF NOT EXISTS t (…) DISTRIBUTE ON RANDOM` | `IF OBJECT_ID('tempdb..#t', 'U') IS NULL CREATE TEMP TABLE t (…)` (temporary, but Netezza has no `IF`) | rejected | documented grammar; `netezza::tests::temp_tables_stay_temporary` |
| A distribution hint only on a `CREATE TABLE` | `DISTRIBUTE ON` after any statement | rejected | documented grammar |
| `FLOAT(n)` → `FLOAT(6)` | `FLOAT(6)(n)` | rejected | `netezza::tests::types` |
| `CREATE NONCLUSTERED INDEX`, an index with `INCLUDE` → the "does not support indexes" comment; a `UNIQUE` index kept | the index as written | rejected: Netezza has no indexes; the unique one is parity, fails loudly (dropping it would drop the uniqueness) | `netezza::tests::statements` |
| A `+` next to a cast to `NVARCHAR`, `CHAR` or `TEXT` → `\|\|` | `+` | rejected (no `+` on strings) | `netezza::tests::functions` |
| `RIGHT(s, a + 1)`, `DATEADD(month, a + 1, d)` applied to the tree | `LENGTH(s)-a+1+1`, `a+1*INTERVAL…` | silently wrong result | `netezza::tests::functions`, `netezza::tests::dates` |
| A reserved word (`user`, `column`) stays unquoted, as in SqlRender; a name the statement quotes stays quoted | the same | parity; known divergence: the same name written bare and bracketed in the same case (`user, [user]`) is quoted both times | `netezza::tests::reserved_words_stay_unquoted` |

### iris

| Behaviour | SqlRender writes | Why | Checked by |
|---|---|---|---|
| Unterminated `SELECT … INTO`, `TRUNCATE`, `UPDATE STATISTICS`, `CREATE CLUSTERED INDEX`, `GROUP BY` translated | as written | rejected | `iris::tests::statements` |
| Multi-row `INSERT … VALUES` → `INSERT … SELECT … UNION ALL SELECT …` | the `VALUES` list | IRIS rejects a `VALUES` list of more than one row. IRIS 2026.1 itself crashes compiling a `UNION ALL` of about 2000 branches, so split longer inserts | `exec_iris::differences_from_sqlrender`, `exec_iris::many_values_rows` |
| `SELECT DISTINCT` of a literal, an alias without `AS`, `TOP n`, `a % 2`, a parameter: valid `%EXACT(…)` items | invalid items (`%EXACT('x') AS 'x'`, `AS TOP 10 a`, …) | rejected | `exec_iris::differences_from_sqlrender` |
| `%EXACT` around `GROUP BY` items only; `ROLLUP` / `CUBE` / `GROUPING SETS` kept | `%EXACT(a EXCEPT SELECT …)`, `%EXACT(ROLLUP(a))` | rejected; the kept `ROLLUP` is parity, fails loudly | `iris::tests::exact` |
| `IF OBJECT_ID('tempdb..#t', 'U') IS NULL CREATE TABLE #t` → `CREATE GLOBAL TEMPORARY TABLE IF NOT EXISTS t` | the `IF …` text in front | rejected | `exec_iris::differences_from_sqlrender` |
| `drvd.a` of a `VALUES` table → `values_table.a` | `drvd.a` | rejected: names no table | `exec_iris::differences_from_sqlrender` |
| `[name]` → `"name"`; a table hint dropped; `CONVERT(DATE, a, 112)` kept | `[name]`; the hint; `TO_DATE(a, 112, 'YYYYMMDD')` | rejected | `exec_iris::differences_from_sqlrender` |

### oracle

| Behaviour | SqlRender writes | Why | Checked by |
|---|---|---|---|
| `DATEDIFF(hh \| mi \| n \| ss \| s, …)` get SqlRender's `DATEDIFF(hour \| minute \| second)` rule (OHDSI/SqlRender PR #414), e.g. `ROUND((TRUNC(CAST(e AS DATE), 'HH24') - TRUNC(CAST(s AS DATE), 'HH24')) * 24)` | the abbreviations as written | rejected | `exec_oracle` (`fixtures/exec/datediff_time_units.sql`, against SQL Server) |
| `NVARCHAR(MAX)`, `TEXT` → `VARCHAR2(1024)` | as written (its row matches `VARCHAR(MAX)` as a whole token) | rejected | unit tests in `transforms/oracle.rs` |

### Bindings (R and Java)

| Behaviour | SqlRender | Why |
|---|---|---|
| `translate_check`, `SqlTranslate.check` and R's long-name warnings work on the parsed SQL: no warning for a name inside a string or comment, and none for SQL that does not parse | scans the raw text | the check shares the translator's parser |
| `SqlRender.renderSql` with fewer values than names, or more, throws `RuntimeException` | ignores extra values; throws `ArrayIndexOutOfBoundsException` when there are fewer values than names | a mismatch is a caller error |
| `createRWrapperForSql` generates `SqlRenderRs::` calls | `SqlRender::` | the wrapper should not need SqlRender installed |
| Every error from the native library (a core error, a panic, a failed JNI call, out-of-memory included) arrives in Java as `RuntimeException`, with the core's error text for a core error | Java's own exception types (`OutOfMemoryError` for out-of-memory) | the JNI layer turns every native failure into one exception type, so none unwinds into the JVM |
| `sparkHandleInsert` writes the statements it rewrites with the Spark generator (keywords upper case, one line, table aliases with `AS`, the escaped quote `'\047'` as `'\''`) and keeps every other statement exactly as written | pastes text with `\r\n` line breaks; collapses runs of spaces and tabs and removes every `;` in every statement, also inside string literals (`'a;b'` becomes `'ab'`) | SqlRender's text handling changes string literals |
| `sparkHandleInsert` rewrites every row of a multi-row `VALUES` | keeps only the first row | SqlRender's output silently loses rows |
| `sparkHandleInsert` matches a quoted insert column (`` `a` ``) to its table column | gives that column `NULL` | SqlRender's output silently loses the value |
| `sparkHandleInsert` keeps a `WITH` before the `INSERT` (`cte_wrapper` is added to it) | drops it | SqlRender's output refers to a CTE that is gone |
| `sparkHandleInsert` leaves an `INSERT … VALUES` whose table it cannot read as written | adds a second `;` | `;;` is an empty statement |
| `sparkHandleInsert` reads the columns of a table named in several statements once, and closes its statements and result sets (and, given a connection string, the connection) | queries each time, closes nothing | fewer round trips, no leaked JDBC objects |
| `StringUtils.tokenizeSql` on SQL ending in `-` or `/` returns that character as a token; `StringUtils.replaceAll` with an empty search string returns the string; the copy constructor of `StringUtils.Token` copies `inQuotes` | throws `StringIndexOutOfBoundsException`; loops forever; leaves `inQuotes` false | SqlRender fails |

## Releases

Push a version tag on the reviewed commit to run [the release workflow](.github/workflows/release.yml).
Use `v1.2.0` for a regular release or `v1.2.0-alpha.1`, `v1.2.0-beta.1` or `v1.2.0-rc.1`
for a GitHub prerelease. Use increasing versions and keep published tags immutable.
The workflow stamps the build checkouts from the tag. No version bump commit is needed.

GitHub Releases is the only publication destination. Each release includes generated notes,
the Java jar with native libraries, the vendored R source package, the WASM package for
Node and Deno, and `SHA256SUMS`. Download all four files and run `sha256sum -c SHA256SUMS`.
Install the WASM archive locally with e.g. `npm install ./sqlrender-rs-wasm-1.2.0.tgz`.

R requires numeric versions. Stable releases use the tag without its leading `v`.
Prereleases append `.1.N` for alpha, `.2.N` for beta or `.3.N` for rc. For example,
`v1.2.0-rc.1` produces `SqlRenderRs_1.2.0.3.1.tar.gz`. R sorts this above `1.2.0`,
so explicitly install the stable tarball when switching from a prerelease.

Run `python3 -m unittest discover -s tools/release` with Python 3.11+ to check the tag
rules and package versions locally. If a build fails, rerun the failed jobs on the original
tag. The workflow will not overwrite an existing release.

## Development

```sh
cargo test -j 2 --workspace
make fixtures   # re-record fixtures (needs R with SqlRender, and Python)
make record-spark-insert   # re-record spark_insert.json (needs Java and the SqlRender R package)
```
