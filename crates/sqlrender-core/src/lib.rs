//! sqlrender-core: SqlRender-compatible SQL translation on top of polyglot-sql.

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
#[doc(hidden)]
pub use translate::{__translate_statement_empty_pipeline, guarded};
pub use translate::{translate, translate_single_statement};
pub use transpile::transpile;
