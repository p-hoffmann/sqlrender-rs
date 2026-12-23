//! Translation between any two database engines.
//!
//! [`Engine`] names an engine; [`translate()`] translates SQL from one engine to another in a
//! [`Mode`], with [`Options`], and [`capabilities()`] says which modes a pair has:
//!
//! - [`Mode::Compatible`]: SqlRender's output, byte for byte, for OHDSI SQL (T-SQL with
//!   `@parameters`, [`Engine::SqlServer`]) to every SqlRender dialect (`crate::translate`);
//! - [`Mode::Preserving`]: HANA's verified mappings to PostgreSQL and DuckDB
//!   (`crate::translate_from`), and otherwise, for two engines with a polyglot dialect each
//!   (never to HANA), polyglot's transpilation, raising on every construct it knows the target
//!   lacks;
//! - [`Mode::Exact`]: DuckDB over HANA (`crate::translate_duckdb_to_hana`) and HANA to DuckDB,
//!   proven to return the source's rows; it needs the target's [`Catalog`].
//!
//! The crate root re-exports [`translate()`] as `translate_between`.

mod id;

pub use id::Engine;

#[cfg(any(feature = "sqlrender", feature = "duckdb-to-hana"))]
mod api;
#[cfg(any(feature = "sqlrender", feature = "duckdb-to-hana"))]
mod capabilities;
#[cfg(any(feature = "sqlrender", feature = "duckdb-to-hana"))]
pub(crate) mod label;
#[cfg(any(feature = "sqlrender", feature = "duckdb-to-hana"))]
pub(crate) mod overrides;
#[cfg(any(feature = "sqlrender", feature = "duckdb-to-hana"))]
mod regex;
#[cfg(any(feature = "sqlrender", feature = "duckdb-to-hana"))]
pub(crate) mod rules;
#[cfg(any(feature = "sqlrender", feature = "duckdb-to-hana"))]
pub(crate) mod semantics;
#[cfg(any(feature = "sqlrender", feature = "duckdb-to-hana"))]
pub(crate) mod types;

#[cfg(any(feature = "sqlrender", feature = "duckdb-to-hana"))]
pub use api::{
    capabilities, column_type, translate, Admission, Catalog, Column, Fallback, NameScope, Options,
    OutputNames, Table, Translated, ValueRule,
};
#[cfg(any(feature = "sqlrender", feature = "duckdb-to-hana"))]
pub use capabilities::{Capabilities, Construct, Rewrite, Support, TypeClass, Verdict};
#[cfg(any(feature = "sqlrender", feature = "duckdb-to-hana"))]
#[doc(hidden)]
pub use overrides::{
    OverrideKind, OverrideProbes, __override_kinds, __override_pairs, __overrides,
};
#[cfg(any(feature = "sqlrender", feature = "duckdb-to-hana"))]
pub use semantics::FnId;
#[cfg(any(feature = "sqlrender", feature = "duckdb-to-hana"))]
pub use types::{views, NType, View};

/// How a translation treats what the source engine's SQL means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    /// SqlRender's output, byte for byte: OHDSI SQL (T-SQL with `@parameters`) input only.
    Compatible,
    /// The source's statements written for the target, through verified mappings; a construct
    /// without one is declined.
    Preserving,
    /// Results proven identical on both engines; needs the target's catalog.
    Exact,
}

/// How a `?` parameter of HANA input is written for the target.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ParamStyle {
    /// `?`, as written (JDBC, ODBC and most drivers; the usual choice for SQL Server). A
    /// statement whose target translation reorders or repeats parameters (T-SQL prints
    /// `LIMIT ? OFFSET ?` as `OFFSET ? ROWS FETCH NEXT ? ROWS ONLY`) is
    /// [`crate::TranslateError::Unsupported`], since positional values would bind wrongly.
    #[default]
    Question,
    /// `$1`, `$2`, … numbered in order of appearance (PostgreSQL and DuckDB drivers). polyglot
    /// spells a numbered parameter `@P1` for SQL Server.
    Dollar,
}

/// A parameter's value, as the caller would bind it (see `Admission::admits` and
/// `PushdownSql::admits`). Its `Debug` shows the kind and a text's length, never the value.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ParamValue<'a> {
    /// `NULL`.
    Null,
    /// A text (for a `VARCHAR` parameter).
    Text(&'a str),
    /// An integer (for an integer parameter).
    Integer(i64),
}

impl std::fmt::Debug for ParamValue<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ParamValue::Null => f.write_str("Null"),
            ParamValue::Text(s) => write!(f, "Text(<{} bytes>)", s.len()),
            ParamValue::Integer(_) => f.write_str("Integer(<redacted>)"),
        }
    }
}
