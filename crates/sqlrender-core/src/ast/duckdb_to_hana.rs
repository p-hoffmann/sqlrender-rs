//! DuckDB SQL pushed down to SAP HANA (see [`crate::translate_duckdb_to_hana()`]).

use crate::error::TranslateError;

/// The HANA side of the names in a DuckDB statement: how HANA spells a schema, a table and
/// its columns. DuckDB matches names ignoring case; HANA does not.
pub trait HanaCatalog {
    /// Exact HANA spelling of a schema, or None if absent / ambiguous by case.
    fn schema(&self, name: &str) -> Option<String>;
    /// Exact HANA spelling of a table and its columns in declared order.
    fn table(&self, schema: &str, name: &str) -> Option<HanaTable>;
}

/// A HANA table as [`HanaCatalog::table`] gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HanaTable {
    /// The table's name as HANA spells it.
    pub name: String,
    /// Its columns as HANA spells them, in declared order.
    pub columns: Vec<String>,
}

/// A statement for HANA and the number of columns it returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushdownSql {
    /// The HANA statement.
    pub sql: String,
    /// The number of columns of its result.
    pub columns: usize,
}

pub(crate) fn translate(
    _sql: &str,
    _catalog_alias: &str,
    _default_schema: Option<&str>,
    _catalog: &dyn HanaCatalog,
) -> Result<PushdownSql, TranslateError> {
    Err(TranslateError::Unsupported {
        construct: "DuckDB input".to_string(),
        target: "hana".to_string(),
    })
}
