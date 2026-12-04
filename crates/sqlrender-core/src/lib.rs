//! sqlrender-core: SqlRender-compatible SQL translation on top of polyglot-sql.
//!
//! # Coverage
//!
//! The supported targets ([`supported_dialects`]: DuckDB, TrexDB, PostgreSQL, SQL Server, PDW,
//! Synapse, SQLite, SQLite extended) are validated against SqlRender's test suite fixtures and
//! against a pattern corpus (`fixtures/sqlrender/patterns.json`, recorded from SqlRender's
//! `replacementPatterns.csv` by running SqlRender itself), and DuckDB, PostgreSQL and SQLite
//! also by executing translated SQL. Each
//! supported target must translate all but a small, listed share of both. The corpus samples
//! SqlRender's rules, one instantiation per pattern, rather than covering every input a pattern
//! matches, so SQL that relies on a pattern in a shape the corpus does not record may translate
//! differently, or return an error.

pub(crate) mod ast;
pub mod dialect;
pub mod error;
pub(crate) mod hints;
pub mod options;
pub mod render;
pub mod split;
pub(crate) mod tokenize;
mod translate;
mod transpile;

pub use dialect::{supported_dialects, TargetDialect};
pub use error::{RenderError, TranslateError};
pub use options::{generate_session_id, global_session_id, TranslateOptions};
pub use render::{render, render_check};
pub use split::split_sql;
#[doc(hidden)]
pub use translate::{__translate_statement_empty_pipeline, guarded};
pub use translate::{translate, translate_single_statement};
pub use transpile::transpile;
