//! sqlrender-core: SqlRender-compatible SQL translation on top of polyglot-sql.
//!
//! # Coverage
//!
//! The supported targets ([`supported_dialects`]: every SqlRender dialect, DuckDB, TrexDB,
//! PostgreSQL, SQL Server, PDW, Synapse, SQLite, SQLite extended, Redshift, Snowflake, Oracle,
//! Spark, BigQuery, Hive, Impala, Netezza and IRIS) are validated against SqlRender's test
//! suite fixtures and against a pattern corpus (`fixtures/sqlrender/patterns.json`, recorded
//! from SqlRender's `replacementPatterns.csv` by running SqlRender itself), and DuckDB,
//! PostgreSQL, SQLite, SQL Server, Oracle, BigQuery (emulator), Spark, Hive and IRIS also by
//! executing translated SQL. Each supported target must translate
//! all but a small, listed share of both: at most 5% of its cases may fail because our output
//! is wrong; the rest of the listed failures are invalid inputs, equivalent spellings, or
//! deliberate differences where SqlRender's recorded output is wrong. The
//! corpus samples SqlRender's rules, one
//! instantiation per pattern, rather than covering every input a pattern matches, so SQL that
//! relies on a pattern in a shape the corpus does not record may translate differently, or
//! return an error.
//!
//! # Differences from SqlRender
//!
//! Parity with SqlRender is the rule. Translation goes beyond it only where SqlRender's output
//! is silently wrong, or invalid and blocking on the target; where SqlRender's output fails
//! loudly it is kept. Every intentional difference, per target, with why and how it was
//! checked, is listed in the README section
//! ["Where output differs from SqlRender"](https://github.com/p-hoffmann/sqlrender-rs#where-output-differs-from-sqlrender).
//!
//! # Any engine to any engine
//!
//! [`translate_between()`] translates from one [`engine::Engine`] to another in a [`Mode`]:
//! `Compatible` (SqlRender's output, OHDSI SQL input), `Preserving` (verified mappings, or
//! polyglot's transpilation) or `Exact` (results proven identical; it needs the target's
//! catalog). [`capabilities()`] says which modes a pair has. [`translate()`],
//! [`translate_from()`] and [`translate_duckdb_to_hana()`] are its paths; see [`engine`].
//!
//! # Features
//!
//! - `sqlrender` (default): everything above: [`translate()`], [`render()`], [`split_sql`],
//!   [`transpile()`] and the rest of the API.
//! - `duckdb-to-hana` (default): [`translate_duckdb_to_hana()`] and
//!   [`translate_duckdb_to_hana_with_params()`]; it is `engine-duckdb`, `engine-hana` and
//!   `exact`. With `default-features = false` and this feature alone, only DuckDB → HANA is
//!   built (polyglot's DuckDB reader, its DuckDB → HANA rewrites and its HANA writer), for
//!   consumers that need nothing else.
//! - `exact` (default): [`Mode::Exact`] in [`translate_between()`], for the pairs whose
//!   engines are both built.
//! - `engine-duckdb`, `engine-hana`, `engine-postgresql`, `engine-tsql` (SQL Server) and
//!   `engine-oracle`: one engine each, with its polyglot dialect, its semantics, its source side
//!   and its `Exact` pairs with the other engines built. `sqlrender` turns them all on.

pub(crate) mod ast;
#[cfg(feature = "sqlrender")]
pub mod bindings;
#[cfg(feature = "sqlrender")]
mod check;
#[cfg(feature = "sqlrender")]
pub mod dialect;
pub mod engine;
pub mod error;
#[cfg(feature = "sqlrender")]
pub(crate) mod hints;
#[cfg(feature = "sqlrender")]
pub mod options;
#[cfg(feature = "duckdb-to-hana")]
mod pushdown;
#[cfg(feature = "sqlrender")]
pub mod render;
#[cfg(feature = "sqlrender")]
mod spark_insert;
#[cfg(feature = "sqlrender")]
pub mod split;
mod stack;
#[cfg(feature = "sqlrender")]
pub(crate) mod tokenize;
mod translate;
#[cfg(feature = "sqlrender")]
mod transpile;

#[cfg(feature = "sqlrender")]
pub use check::translate_check;
#[cfg(feature = "sqlrender")]
pub use dialect::{supported_dialects, temp_table_prefix, Engine, SourceDialect, TargetDialect};
#[cfg(any(feature = "sqlrender", feature = "exact"))]
pub use engine::{capabilities, translate as translate_between, Mode, Options, Translated};
pub use error::{RenderError, TranslateError};
#[cfg(feature = "sqlrender")]
pub use options::{
    generate_session_id, global_session_id, ParamStyle, ParamType, TranslateOptions,
};
#[cfg(feature = "duckdb-to-hana")]
pub use pushdown::{translate_duckdb_to_hana, translate_duckdb_to_hana_with_params};
#[cfg(feature = "duckdb-to-hana")]
pub use pushdown::{
    DuckDbParamType, HanaCatalog, HanaColumn, HanaTable, ParamRule, ParamValue, PushdownSql,
    MAX_TEXT_PARAM,
};
#[cfg(feature = "sqlrender")]
pub use render::{render, render_check};
#[cfg(feature = "sqlrender")]
pub use spark_insert::{spark_handle_insert, spark_insert_targets};
#[cfg(feature = "sqlrender")]
pub use split::split_sql;
#[cfg(feature = "sqlrender")]
#[doc(hidden)]
pub use translate::__translate_statement_empty_pipeline;
#[doc(hidden)]
pub use translate::guarded;
#[cfg(feature = "sqlrender")]
pub use translate::{translate, translate_from, translate_single_statement};
#[cfg(feature = "sqlrender")]
pub use transpile::transpile;

/// The red zone of the core's stack growth (`stack.rs`): polyglot's. Not part of the API.
#[doc(hidden)]
pub const __STACK_RED_ZONE: usize = stack::RED_ZONE;

/// Every marker the translator puts into polyglot's tree while it works. None may appear in
/// translated SQL; `tests/leak.rs` checks that. Not part of the API.
#[cfg(feature = "sqlrender")]
#[doc(hidden)]
pub fn __internal_markers() -> &'static [&'static str] {
    ast::transforms::MARKERS
}
