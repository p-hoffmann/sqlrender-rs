//! sqlrender-core: SqlRender-compatible SQL translation on top of polyglot-sql.
//!
//! # Coverage
//!
//! The supported targets ([`supported_dialects`]: DuckDB, TrexDB, PostgreSQL, SQL Server,
//! Synapse) are validated against SqlRender's test suite fixtures, and DuckDB and PostgreSQL
//! also by executing translated SQL. They are not yet validated against SqlRender's full rule
//! set (its `replacementPatterns.csv`). SQL that relies on a SqlRender pattern no test covers may
//! translate differently, or return an error. A corpus derived from every pattern is planned
//! for the next milestone.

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
