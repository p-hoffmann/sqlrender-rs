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
mod rows;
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
pub use rows::{CatalogError, CatalogRow, RowCatalog, RowError};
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

impl Mode {
    /// The mode's name: `compatible`, `preserving` or `exact`.
    pub fn name(self) -> &'static str {
        match self {
            Mode::Compatible => "compatible",
            Mode::Preserving => "preserving",
            Mode::Exact => "exact",
        }
    }
}

impl std::fmt::Display for Mode {
    /// [`Mode::name`].
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

impl std::str::FromStr for Mode {
    type Err = ParseNameError;

    /// The mode named `s` ([`Mode::name`]), ignoring case and surrounding whitespace.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        [Mode::Compatible, Mode::Preserving, Mode::Exact]
            .into_iter()
            .find(|m| s.trim().eq_ignore_ascii_case(m.name()))
            .ok_or_else(|| {
                ParseNameError::new(format!(
                    "unknown mode '{s}'; valid modes: compatible, preserving, exact"
                ))
            })
    }
}

/// A name that [`Mode`], [`ParamStyle`] or [`NType`] does not know (their `FromStr`); its
/// message names the valid ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseNameError {
    message: String,
}

impl ParseNameError {
    pub(crate) fn new(message: String) -> Self {
        ParseNameError { message }
    }
}

impl std::fmt::Display for ParseNameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ParseNameError {}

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

impl ParamStyle {
    /// The style's name: `question` or `dollar`.
    pub fn name(self) -> &'static str {
        match self {
            ParamStyle::Question => "question",
            ParamStyle::Dollar => "dollar",
        }
    }
}

impl std::fmt::Display for ParamStyle {
    /// [`ParamStyle::name`].
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

impl std::str::FromStr for ParamStyle {
    type Err = ParseNameError;

    /// The style named `s` ([`ParamStyle::name`]), ignoring case and surrounding whitespace.
    /// The error does not repeat `s`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        [ParamStyle::Question, ParamStyle::Dollar]
            .into_iter()
            .find(|p| s.trim().eq_ignore_ascii_case(p.name()))
            .ok_or_else(|| {
                ParseNameError::new(
                    "unknown parameter style; valid styles: question, dollar".to_string(),
                )
            })
    }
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

#[cfg(test)]
mod tests {
    use super::{Mode, ParamStyle};

    #[test]
    fn modes_parse_by_name_ignoring_case() {
        for mode in [Mode::Compatible, Mode::Preserving, Mode::Exact] {
            assert_eq!(mode.name().parse::<Mode>(), Ok(mode));
            assert_eq!(mode.to_string(), mode.name());
        }
        assert_eq!(" Exact ".parse::<Mode>(), Ok(Mode::Exact));
        assert_eq!(
            "fast".parse::<Mode>().unwrap_err().to_string(),
            "unknown mode 'fast'; valid modes: compatible, preserving, exact"
        );
    }

    #[test]
    fn param_styles_parse_by_name_ignoring_case() {
        assert_eq!("question".parse::<ParamStyle>(), Ok(ParamStyle::Question));
        assert_eq!(" DOLLAR".parse::<ParamStyle>(), Ok(ParamStyle::Dollar));
        assert_eq!(ParamStyle::Dollar.to_string(), "dollar");
        for bad in ["", "named", "$1"] {
            assert_eq!(
                bad.parse::<ParamStyle>().unwrap_err().to_string(),
                "unknown parameter style; valid styles: question, dollar"
            );
        }
    }
}
