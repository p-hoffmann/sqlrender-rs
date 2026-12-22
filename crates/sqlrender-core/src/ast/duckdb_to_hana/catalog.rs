/// The HANA side of the names in a DuckDB statement: how HANA spells a schema, a table and
/// its columns, and the columns' types. DuckDB matches names ignoring case; HANA does not.
///
/// With a default schema, [`crate::translate_duckdb_to_hana()`] reads a one- or two-part
/// table name as a table of this catalog. DuckDB may read it otherwise: a session's temporary
/// table of that name comes first, and a two-part name may name a DuckDB catalog (`temp`,
/// `system`, `memory`, another attached database). The caller must make sure that cannot
/// happen, or pass no default schema.
pub trait HanaCatalog {
    /// The exact HANA spelling of the schema the DuckDB side binds `name` to, or None if it
    /// binds none. Where HANA has names equal ignoring case, it is the one the DuckDB side
    /// resolves (trex: the first match ignoring case in the catalog's listing order).
    fn schema(&self, name: &str) -> Option<String>;
    /// The exact HANA spelling of the table the DuckDB side binds `name` to (in the schema as
    /// [`HanaCatalog::schema`] spells it), resolved as for a schema, and its columns in
    /// declared order as the DuckDB side sees them; None if it binds none. A column name that
    /// still matches more than one of them ignoring case is declined by the translation.
    fn table(&self, schema: &str, name: &str) -> Option<HanaTable>;
}

/// A HANA table as [`HanaCatalog::table`] gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HanaTable {
    /// The table's name as HANA spells it.
    pub name: String,
    /// Its columns, in declared order.
    pub columns: Vec<HanaColumn>,
}

/// A column of a [`HanaTable`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HanaColumn {
    /// The column's name as HANA spells it.
    pub name: String,
    /// HANA's `DATA_TYPE_NAME` of the column (`SYS.TABLE_COLUMNS`, `SYS.VIEW_COLUMNS`), such as
    /// `INTEGER` or `NVARCHAR`.
    pub data_type: String,
}
