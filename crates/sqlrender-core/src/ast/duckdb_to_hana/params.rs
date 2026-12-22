use super::build::unparen;
use polyglot_sql::expressions::{Literal, Parameter, ParameterStyle};
use polyglot_sql::traversal::ExpressionWalk;
use polyglot_sql::Expression;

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

/// A parameter's value, as the caller would bind it (see [`PushdownSql::admits`]). Its `Debug`
/// shows the kind and a text's length, never the value.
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
pub(super) fn admitted(rule: &ParamRule, value: ParamValue<'_>) -> bool {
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

/// Whether `e` holds a parameter (`$n`, `?` or a named one) anywhere.
pub(super) fn has_parameter(e: &Expression) -> bool {
    e.contains(|x| matches!(x, Expression::Parameter(_) | Expression::Placeholder(_)))
}

/// Whether `e` is `upper(…)`, in parentheses or not.
pub(super) fn case_mapped(e: &Expression) -> bool {
    matches!(unparen(e), Expression::Upper(_))
}

/// Whether `e` is, in parentheses or not, an ASCII string literal without a lower-case letter
/// (`a` to `z`) or `upper` of an ASCII string literal: the same ASCII text on DuckDB and HANA,
/// which `upper(s)` equals exactly when a case-insensitive match would (see "Case mapping").
pub(super) fn upper_constant(e: &Expression) -> bool {
    let ascii = |e: &Expression, lower_ok: bool| {
        matches!(unparen(e), Expression::Literal(l)
            if matches!(l.as_ref(), Literal::String(s)
                if s.is_ascii() && (lower_ok || !s.bytes().any(|b| b.is_ascii_lowercase()))))
    };
    match unparen(e) {
        Expression::Upper(f) => ascii(&f.this, true),
        e => ascii(e, false),
    }
}

/// The number `n` of a positional parameter `$n`; None for any other parameter.
pub(super) fn dollar_index(p: &Parameter) -> Option<u32> {
    match (p.style, p.index, &p.name, &p.expression) {
        (ParameterStyle::Dollar, Some(n), None, None)
            if n >= 1 && !p.quoted && !p.string_quoted =>
        {
            Some(n)
        }
        _ => None,
    }
}

/// The number `n` of `e` if it is `$n`, in parentheses or not.
pub(super) fn dollar_parameter(e: &Expression) -> Option<u32> {
    match unparen(e) {
        Expression::Parameter(p) => dollar_index(p),
        _ => None,
    }
}

/// The parameter `n` of `e`, if `e` is `upper($n)` (in parentheses or not): a constant against
/// `upper` of other text when its value is ASCII (see "Case mapping").
pub(super) fn upper_parameter(e: &Expression) -> Option<u32> {
    match unparen(e) {
        Expression::Upper(f) => dollar_parameter(&f.this),
        _ => None,
    }
}
