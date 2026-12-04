//! sqlrender-core: SqlRender-compatible SQL translation on top of polyglot-sql.

pub mod dialect;
pub mod error;

pub use dialect::{supported_dialects, TargetDialect};
pub use error::TranslateError;
