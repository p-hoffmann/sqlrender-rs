//! DuckDB queries pushed down to SAP HANA: trex's entry points, [`translate_duckdb_to_hana`]
//! and [`translate_duckdb_to_hana_with_params`], over [`crate::engine::translate()`] in
//! [`Mode::Exact`] (the generic walker, `ast::exact`, over DuckDB's and HANA's semantics), and
//! the types of their signatures ([`HanaCatalog`], [`DuckDbParamType`], [`PushdownSql`], …),
//! with their conversions to the engine API's neutral ones.

pub use crate::engine::ParamValue;
use crate::engine::{
    self, views, Catalog, Column, Engine, Fallback, Mode, NType, NameScope, Options, OutputNames,
    Table, ValueRule,
};
use crate::error::TranslateError;

/// Translates one DuckDB query into SAP HANA SQL that returns the same rows, for running the
/// query on HANA instead of on DuckDB.
///
/// `catalog_alias` is the name the HANA database is attached under in DuckDB (`h` in
/// `h.cdm.person`); every table must be in it, as `<catalog_alias>.<schema>.<table>`, or, with
/// a `default_schema` (the DuckDB session's default is that catalog and schema), as
/// `<schema>.<table>` or `<table>`. A `WITH` query's own names are its own. `catalog` gives
/// HANA's spelling of each schema, table and column, and each column's type; DuckDB matches
/// names ignoring case.
///
/// With a `default_schema`, a one- or two-part name is taken to be a HANA table, but DuckDB
/// may resolve it otherwise: a temporary table of the session with that name comes first, and
/// `x.t` may be table `t` of a DuckDB catalog `x` (`temp`, `system`, `memory`, or another
/// attached database). The caller must rule both out (or pass no `default_schema`); this
/// function cannot see DuckDB's session.
///
/// The result's select list is exactly [`crate::PushdownSql::columns`] items, aliased `"c1"` …
/// `"cN"` in order; `*` and `t.*` are expanded from `catalog`. Anything without a translation
/// known to give DuckDB's result (another statement kind, another catalog, a parameter, a
/// function, a comparison of operands DuckDB and HANA convert differently, …) is
/// [`TranslateError::Unsupported`], with `target` `"hana"`. For a statement with parameters,
/// see [`translate_duckdb_to_hana_with_params`]; this is that function without any.
///
/// # The caller's part
///
/// "The same rows" holds only when the caller does all of this (trex's pushdown does):
///
/// - DuckDB sees each HANA column with the type trex's HANA scan gives it (`map_hana_type`:
///   `TINYINT` and `SMALLINT` as `SMALLINT`, `REAL` as `FLOAT`, `DECIMAL` and `SMALLDECIMAL` as
///   `DOUBLE`, `DATE`, `TIME`, `SECONDDATE` and `TIMESTAMP` as ISO text). The translation
///   computes what DuckDB computes on those types.
/// - DuckDB binds the statement first (trex: `DESCRIBE`), and a statement it rejects is not
///   pushed down. The translation does not repeat DuckDB's binder: it may translate a statement
///   DuckDB would reject (the select list of an `EXISTS` subquery, for one, is written
///   `SELECT 1`).
/// - Each result column is cast to DuckDB's type of it, from that `DESCRIBE`. HANA's result
///   type may differ where every value converts exactly: HANA's `INTEGER` for DuckDB's `BIGINT`
///   or `HUGEINT`, and a HANA `DECIMAL` returned as it is, which must be converted to `DOUBLE`
///   as trex's scan converts a `DECIMAL` column (hdbconnect's `BigDecimal` to `f64`). The cast
///   must be DuckDB's own `CAST` (trex: `SELECT CAST("c1" AS <type>) …` over the scan): a
///   top-level `CAST(x AS DECIMAL(p, s))` of a `DOUBLE` is returned as that `DOUBLE`, and the
///   caller's cast is the conversion DuckDB would have made (see "Decimal output columns" in
///   the module documentation).
/// - A statement that fails on HANA (a division by zero, for one) is run on DuckDB instead.
/// - The reverse is an accepted difference: where DuckDB fails at run time (an `INTEGER`
///   overflow, a `SUM` past `HUGEINT`), HANA may return a value.
pub fn translate_duckdb_to_hana(
    sql: &str,
    catalog_alias: &str,
    default_schema: Option<&str>,
    catalog: &dyn HanaCatalog,
) -> Result<PushdownSql, TranslateError> {
    translate_duckdb_to_hana_with_params(sql, catalog_alias, default_schema, catalog, &[])
}

/// [`translate_duckdb_to_hana`] of a statement with parameters `$1`, `$2`, …: `params[i]` is
/// the DuckDB type of `$i+1`.
///
/// # Parameters
///
/// `params` are the types DuckDB binds the parameters to when it runs the statement with the
/// caller's values: the prepared statement's parameter types, or, where DuckDB binds the
/// statement again for a value of another type, that value's type. A parameter of a type other
/// than `VARCHAR`, `TINYINT`, `SMALLINT`, `INTEGER` and `BIGINT`
/// ([`crate::DuckDbParamType::Other`]), a `$n` without a type (`n > params.len()`), `?` and named
/// parameters are [`TranslateError::Unsupported`]. A parameter `params` gives that the
/// statement does not use is ignored.
///
/// The HANA statement writes each parameter as a positional `?` with a cast to its type.
/// [`crate::PushdownSql::binds`] says which parameter each `?` binds, in order (a `$n` written
/// twice binds twice). The values are not known here, so the result also says what they must
/// be ([`crate::PushdownSql::params`]):
///
/// - On every execution, before binding, the caller MUST check [`crate::PushdownSql::admits`]
///   with that execution's values, and run that execution on DuckDB where it is false. It
///   requires each value to be `NULL` or of its parameter's type and range, a text of at most
///   [`crate::MAX_TEXT_PARAM`] UTF-16 code units (an `NVARCHAR(5000)` on HANA), and an ASCII
///   text for every text parameter of a statement with `upper` (`upper(s) = upper($1)`,
///   `upper($1) = 'A'`, or `$2` anywhere beside an `upper`).
/// - The caller binds the value DuckDB runs the statement with: where DuckDB converts the
///   caller's value to the parameter's type, the converted value, as DuckDB converts it.
/// - A text is bound as a string (`NVARCHAR`), an integer as an integer, `NULL` as `NULL`.
/// - Parameter values never appear in the SQL text, and the translation depends only on their
///   types: one translation serves every set of values it admits.
pub fn translate_duckdb_to_hana_with_params(
    sql: &str,
    catalog_alias: &str,
    default_schema: Option<&str>,
    catalog: &dyn HanaCatalog,
    params: &[DuckDbParamType],
) -> Result<PushdownSql, TranslateError> {
    let scan = Scan(catalog);
    let opts = Options {
        mode: Mode::Exact,
        catalog: Some(&scan),
        view: &views::TREX_HANA_SCAN,
        names: NameScope {
            catalog_alias: Some(catalog_alias.to_string()),
            default_schema: default_schema.map(str::to_string),
        },
        params: params.iter().copied().map(NType::from).collect(),
        output: OutputNames::Positional,
        fallback: Fallback::Decline,
        ..Options::default()
    };
    let translated = engine::translate(sql, Engine::DuckDb, Engine::Hana, &opts)?;
    Ok(PushdownSql {
        sql: translated.statements.into_iter().next().unwrap_or_default(),
        columns: translated.columns.unwrap_or_default(),
        binds: translated.binds,
        params: translated
            .admits
            .rules
            .iter()
            .map(ParamRule::from)
            .collect(),
    })
}

/// A [`HanaCatalog`] as an engine [`Catalog`]: every column seen through the view.
struct Scan<'a>(&'a dyn HanaCatalog);

impl Catalog for Scan<'_> {
    fn schema(&self, name: &str) -> Option<String> {
        self.0.schema(name)
    }

    fn table(&self, schema: &str, name: &str) -> Option<Table> {
        let HanaTable { name, columns } = self.0.table(schema, name)?;
        Some(Table {
            name,
            columns: columns
                .into_iter()
                .map(|HanaColumn { name, data_type }| Column {
                    name,
                    target_type: data_type,
                    source_type: None,
                })
                .collect(),
        })
    }
}

/// The neutral type of a DuckDB parameter type: [`DuckDbParamType::Other`] is
/// `NType::Opaque("OTHER")`.
impl From<DuckDbParamType> for NType {
    fn from(t: DuckDbParamType) -> Self {
        let int = |bits| NType::Int { bits, signed: true };
        match t {
            DuckDbParamType::Varchar => NType::Text {
                max_units: None,
                fixed: false,
            },
            DuckDbParamType::TinyInt => int(8),
            DuckDbParamType::SmallInt => int(16),
            DuckDbParamType::Integer => int(32),
            DuckDbParamType::BigInt => int(64),
            DuckDbParamType::Other => NType::Opaque("OTHER".to_string()),
        }
    }
}

/// The DuckDB parameter type of a neutral type: `VARCHAR` for an unbounded text, the signed
/// integers of 8 to 64 bits, [`DuckDbParamType::Other`] for anything else.
impl From<NType> for DuckDbParamType {
    fn from(t: NType) -> Self {
        match t {
            NType::Text {
                max_units: None,
                fixed: false,
            } => DuckDbParamType::Varchar,
            NType::Int { bits, signed: true } => match bits {
                8 => DuckDbParamType::TinyInt,
                16 => DuckDbParamType::SmallInt,
                32 => DuckDbParamType::Integer,
                64 => DuckDbParamType::BigInt,
                _ => DuckDbParamType::Other,
            },
            _ => DuckDbParamType::Other,
        }
    }
}

/// A parameter rule of the DuckDB → HANA translation as a neutral one: a `VARCHAR` takes at
/// most [`MAX_TEXT_PARAM`] UTF-16 code units.
impl From<&ParamRule> for ValueRule {
    fn from(rule: &ParamRule) -> Self {
        ValueRule {
            ty: rule.param_type.into(),
            used: rule.used,
            ascii: rule.ascii,
            max_text_units: (rule.param_type == DuckDbParamType::Varchar)
                .then_some(MAX_TEXT_PARAM as u32),
        }
    }
}

/// A neutral parameter rule as one of the DuckDB → HANA translation (its type through
/// `DuckDbParamType::from`).
impl From<&ValueRule> for ParamRule {
    fn from(rule: &ValueRule) -> Self {
        ParamRule {
            param_type: rule.ty.clone().into(),
            used: rule.used,
            ascii: rule.ascii,
        }
    }
}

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

/// The DuckDB type of a parameter `$n` of the statement: the type DuckDB binds it to when it
/// runs the statement with the caller's values (see "Parameters" in
/// [`crate::translate_duckdb_to_hana_with_params()`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuckDbParamType {
    /// `VARCHAR`.
    Varchar,
    /// `TINYINT` (8 bits, signed).
    TinyInt,
    /// `SMALLINT`.
    SmallInt,
    /// `INTEGER`.
    Integer,
    /// `BIGINT`.
    BigInt,
    /// Any other type: a statement that uses the parameter is unsupported.
    Other,
}

impl DuckDbParamType {
    /// The parameter type DuckDB names `name` (its `LogicalType` name: `VARCHAR`, `TINYINT`,
    /// `SMALLINT`, `INTEGER`, `BIGINT`, in any case); [`DuckDbParamType::Other`] for any other name.
    pub fn from_duckdb(name: &str) -> Self {
        match name.trim().to_ascii_uppercase().as_str() {
            "VARCHAR" => DuckDbParamType::Varchar,
            "TINYINT" => DuckDbParamType::TinyInt,
            "SMALLINT" => DuckDbParamType::SmallInt,
            "INTEGER" => DuckDbParamType::Integer,
            "BIGINT" => DuckDbParamType::BigInt,
            _ => DuckDbParamType::Other,
        }
    }
}

/// What the translation requires of the value of one parameter (see [`PushdownSql::admits`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParamRule {
    /// The parameter's type, as the caller gave it.
    pub param_type: DuckDbParamType,
    /// Whether the statement uses the parameter (binds it at least once).
    pub used: bool,
    /// Whether a text value must be ASCII: a text parameter of a statement with `upper` (see
    /// "Case mapping").
    pub ascii: bool,
}

/// The longest text value a parameter takes, in UTF-16 code units: it is an `NVARCHAR(5000)`
/// on HANA.
pub const MAX_TEXT_PARAM: usize = 5000;

/// A statement for HANA and the number of columns it returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushdownSql {
    /// The HANA statement. A parameter is written as a positional `?`.
    pub sql: String,
    /// The number of columns of its result.
    pub columns: usize,
    /// For each `?` of [`PushdownSql::sql`], in the order they appear, the index of the
    /// parameter it binds among those the caller gave (`$1` is 0). A `$n` that appears twice in
    /// the statement (or that the translation copies) appears twice. Empty without parameters.
    pub binds: Vec<usize>,
    /// For each parameter the caller gave, in order, what its value must be.
    pub params: Vec<ParamRule>,
}

impl PushdownSql {
    /// Whether HANA, with `values` bound (one per parameter the caller gave, in order: `$1`
    /// first), returns DuckDB's result. Each value of a used parameter must be `NULL` or of the
    /// parameter's type (a text for `VARCHAR`, an integer within the integer type's range), a
    /// text of at most [`MAX_TEXT_PARAM`] UTF-16 code units, and ASCII where [`ParamRule::ascii`]
    /// says so. Where it is false, the statement must run on DuckDB.
    ///
    /// The caller MUST call this with the values of every execution, before binding them: the
    /// translation holds only for admitted values, and a prepared statement executed again
    /// with other values must be checked again.
    pub fn admits(&self, values: &[ParamValue<'_>]) -> bool {
        values.len() == self.params.len()
            && self
                .params
                .iter()
                .zip(values)
                .all(|(rule, value)| !rule.used || admitted(rule, *value))
    }
}

/// Whether `value` meets `rule`.
fn admitted(rule: &ParamRule, value: ParamValue<'_>) -> bool {
    match (rule.param_type, value) {
        (DuckDbParamType::Other, _) => false,
        (_, ParamValue::Null) => true,
        (DuckDbParamType::Varchar, ParamValue::Text(s)) => {
            s.encode_utf16().count() <= MAX_TEXT_PARAM && (!rule.ascii || s.is_ascii())
        }
        (DuckDbParamType::TinyInt, ParamValue::Integer(n)) => i8::try_from(n).is_ok(),
        (DuckDbParamType::SmallInt, ParamValue::Integer(n)) => i16::try_from(n).is_ok(),
        (DuckDbParamType::Integer, ParamValue::Integer(n)) => i32::try_from(n).is_ok(),
        (DuckDbParamType::BigInt, ParamValue::Integer(_)) => true,
        _ => false,
    }
}
