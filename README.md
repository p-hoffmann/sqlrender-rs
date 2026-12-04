# sqlrender-rs

A Rust replacement for [OHDSI SqlRender](https://github.com/OHDSI/SqlRender): it renders
parameterized OHDSI SQL and translates it from SQL Server T-SQL to other dialects. Translation
is a sqlglot-style AST transpiler built on [polyglot-sql](https://crates.io/crates/polyglot-sql),
not SqlRender's regex replacement patterns.

- `crates/sqlrender-core`: the library (`render`, `split_sql`, `translate`, `transpile`).
- `crates/sqlrender-cli`: a command-line front end.

## Status (milestone 1)

Translation targets: `duckdb`, `trexdb` (translated exactly like `duckdb`) and `postgresql`.

**Caveat:** these targets are validated against SqlRender's own test suite fixtures
(`fixtures/sqlrender`, recorded from SqlRender's R tests), plus executing translated SQL on
DuckDB and PostgreSQL. They are not yet checked against SqlRender's full rule set
(`inst/csv/replacementPatterns.csv`). SQL that relies on a pattern no test covers may
translate differently from SqlRender, or fail. A corpus derived from every pattern is planned
for milestone 2. Known differences are listed in `fixtures/sqlrender/known_failures.toml`.

## Development

```sh
cargo test -j 2 --workspace
make fixtures   # re-record fixtures (needs R with SqlRender, and Python)
```
