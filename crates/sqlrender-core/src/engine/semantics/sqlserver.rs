//! [`SQLSERVER`]: what SQL Server's SQL (T-SQL) means.
//!
//! ## What SQL Server does differently
//!
//! - Text: under the default collation `SQL_Latin1_General_CP1_CI_AS`, `=`, `GROUP BY`,
//!   `DISTINCT` and `LIKE` ignore case, and trailing spaces (`'a' = 'a '` is true, for every
//!   collation); the order is the collation's, not a code point order. `COLLATE
//!   Latin1_General_BIN2` compares bytes (UTF-16 code units: by code point within the BMP
//!   only), but still ignores trailing spaces, so text equality differs from DuckDB's under
//!   any collation. A character past U+FFFF is two UTF-16 code units. `VARCHAR` holds the
//!   code page's characters only, `NVARCHAR` any text; a string literal without `N` is a
//!   `VARCHAR`.
//! - `NULL`s sort first ascending, last descending, and an order item takes no `NULLS FIRST`
//!   or `NULLS LAST`.
//! - `/` of two integers truncates, `/` by zero is an error (with `ARITHABORT` and
//!   `ANSI_WARNINGS` on, as drivers set them); `count` gives an `INT`; `+` joins texts.
//! - No `BOOLEAN`: `BIT` is a number from 0 to 1, never a predicate.
//! - Parameters are `?` (a driver's) or `@name`; no regular expressions (SQL Server 2022).

use super::{
    int_with_decimal, join_decimals, join_ints, longer, AliasRule, ArgKind, AvgRule, CaseMap,
    Checks, CommaJoin, DivByZero, Dollar, Edge, EngineSemantics, Escape, FloatToInt, FnId,
    FnResult, Fold, Frame, FunctionFact, Identifiers, IntDivision, LikeRules, Literals, Match,
    NullOrder, Numeric, Overflow, ParamSyntax, QueryRules, Question, RegexCi, RegexFlavor,
    Rounding, SignedZero, Temporal, TextCast, TextEquality, TextOrder, TextSemantics, TextToInt,
    TextUnit, Wording, Zone,
};
use crate::engine::types::NType;
use crate::engine::Engine;

/// SQL Server 2022, a database of collation `SQL_Latin1_General_CP1_CI_AS`, sessions with
/// `ANSI_NULLS`, `ANSI_WARNINGS`, `ARITHABORT`, `CONCAT_NULL_YIELDS_NULL` and
/// `QUOTED_IDENTIFIER` on (the drivers' defaults). Each fact is unverified until the probes of
/// the pairs duckdb>sqlserver and sqlserver>duckdb pin it (probe ids are in
/// `fixtures/probes/probes.jsonl`, run by `probes.yml` with `engines=sqlserver`; a probe that
/// fails on a fact changes the fact). What each fact rests on:
///
/// - `column_type`: SQL Server's type names as a `CAST` writes them and as the probe executor
///   spells `INFORMATION_SCHEMA.COLUMNS` (`int`, `nvarchar(50)`, `decimal(10,2)`,
///   `datetime2(6)`, …); `DECIMAL` without a precision a `DECIMAL(18,0)`; `CHAR(n)`,
///   `NCHAR(n)` padded text; `BIT` opaque (no `BOOLEAN`: never compared or computed); every
///   other type opaque. `types`: the names a `CAST` may write (`cast-*`).
/// - `coerce`: integers to the wider; an integer of at most 32 bits and a `FLOAT` to `FLOAT`
///   (`where-double-vs-int-literal`; a `BIGINT` unverified); `FLOAT` with `FLOAT`; an integer and a decimal to a
///   decimal (`where-int-vs-negative-decimal`); a `DATE` and a `DATETIME2` to the
///   `DATETIME2` (`date-eq-timestamp`, `date-lt-timestamp`); unpadded text with unpadded text
///   (equality declines it all the same). Unverified, so `None`: `REAL` with anything (the
///   `real-*` probes read the table `types`, which is not seeded on SQL Server), a decimal with
///   a float, text with anything else, padded text, `BIT`.
/// - `literals`: ASCII strings only (a literal without `N` is code-page text), `INT` integers
///   (a larger one is a `DECIMAL`), decimals of up to 38 digits; no `DATE '…'` or
///   `TIMESTAMP '…'` literal (T-SQL has neither).
/// - `identifiers`: names matched ignoring case, quoted or not (the database's collation;
///   `identifier-case`, `identifier-case-upper`).
/// - `text.order` the default collation (`order-text`, `str-col-lt-col`), no collation verified
///   to order by code point (`Latin1_General_BIN2` does within the BMP only: the order of
///   characters past U+FFFF is unverified, so none is listed); `text.equality` ignoring case
///   (`str-eq-is-case-sensitive`), and trailing spaces (`str-eq-trailing-space`): every text
///   equality, group, `DISTINCT` and `LIKE` against DuckDB declines (a `COLLATE` and
///   `DATALENGTH` rewrite is not proven); `text.unit` and `_` a UTF-16 code unit
///   (`length-substring-non-bmp`, `like-underscore-non-bmp`); `\` as a `LIKE` escape, case
///   mapping, `lower` of ASCII (`ascii_case`) and how long a `+` may grow (`concat_units`)
///   unverified; no limit on text parameters (each is an `NVARCHAR(MAX)`).
/// - `nulls`: first ascending, last descending, no `NULLS FIRST` or `NULLS LAST`
///   (`order-nulls-asc`, `order-nulls-desc`): an order whose `NULL`s the source puts
///   elsewhere declines (a `CASE WHEN x IS NULL` sort key is not proven).
/// - `numeric`: `/` of integers truncates (`int-division`); -0.0 taken as normalised to 0.0
///   (so every computation that may give it on DuckDB declines; `signed-zero-*`); `/` by zero
///   an error (Msg 8134; `int-division-by-zero`); integer overflow, a float cast to an integer,
///   `avg` of integers (an `INT`, truncated), a `DECIMAL` cast to `FLOAT`, `CAST` of text to
///   an integer and `FLOAT` as IEEE 754 unverified; `+`, `-`, `*`, unary `-` of a
///   `SMALLINT` taken to fail past 16 bits (no probe runs it: the fact only declines); `sum`
///   of integers of at most 32 bits an `INT` (failing beyond it), of a `BIGINT` a `BIGINT`:
///   `sum` has no function fact, so it declines (its `INT` fails where DuckDB returns a
///   value).
/// - `temporal`: `current_date` (`CAST(GETDATE() AS DATE)`) in the server's time zone;
///   `DATETRUNC` of a `DATE` unverified (no `DateTrunc` fact).
/// - `regex`: none (SQL Server 2022 has no regular expression match).
/// - `queries`: no order kept from a derived table (`inner-order-derived-where`); a bare
///   `ORDER BY` name reads the alias first (`alias-order-by-shadows-column`) and is an error
///   where two output columns have it (`alias-order-by-star`); a name inside an `ORDER BY`
///   expression unverified (`alias-order-by-expression-shadow`); no alias in `GROUP BY`
///   (`alias-group-by-shadows-column`, `alias-group-by-alias`) or `HAVING`
///   (`alias-having-alias`, `alias-having-shadows-column`); a parameter is never a position;
///   the default frame unverified (`window-count-running-ties`); no `MIN` or `MAX` of a
///   `BIT`; a `FULL JOIN` on any condition unverified (`full-join-non-equi`); how a comma list
///   mixed with `JOIN` groups unverified (`comma-*`).
/// - `params`: `?` in the order they appear (the probe executor binds each as `@Pn`); a
///   text parameter an `NVARCHAR(MAX)` (the pair's spelling writes unbounded text so).
/// - `functions`: `COUNT` and `COUNT(DISTINCT …)` (an `INT`), `MIN`, `MAX`, `TRIM` (spaces
///   only), `UPPER`, `LOWER` (unverified), `YEAR`, `MONTH`, `DAY` (an `INT`), `COALESCE`,
///   `ROW_NUMBER`, `RANK`, `DENSE_RANK` (a `BIGINT`).
/// - `checks`: whether a cast of `'x…'` to an integer fails is not probed on SQL Server, so no
///   check is written for it.
/// - `wording`: `FLOAT`; no integer holds fewer values than another engine sees in it.
pub(crate) static SQLSERVER: EngineSemantics = EngineSemantics {
    engine: Engine::SqlServer,
    display: "SQL Server",
    column_type,
    types: &[
        "TINYINT",
        "SMALLINT",
        "INT",
        "BIGINT",
        "DECIMAL",
        "REAL",
        "FLOAT",
        "VARCHAR",
        "NVARCHAR",
        "DATE",
        "TIME",
        "DATETIME2",
    ],
    coerce,
    literals: Literals {
        string_ascii_only: true,
        max_int_bits: 32,
        max_decimal_digits: 38,
        date: false,
        timestamp: false,
    },
    identifiers: Identifiers {
        unquoted: Fold::Insensitive,
        quoted: Match::Insensitive,
    },
    text: TextSemantics {
        order: TextOrder::Collation("SQL_Latin1_General_CP1_CI_AS"),
        equality: TextEquality::CaseInsensitive,
        unit: TextUnit::Utf16CodeUnit,
        like: LikeRules {
            underscore: TextUnit::Utf16CodeUnit,
            default_escape: Escape::Unverified,
        },
        case_map: CaseMap::Unverified,
        collations: &[],
        max_param_units: None,
        ascii_case: false,
        concat_units: None,
        // `VARCHAR` without a length is `VARCHAR(30)` in a `CAST`, and holds the code page's
        // characters only.
        cast: TextCast::Bounded,
        empty_is_null: false,
    },
    nulls: NullOrder {
        asc_first: true,
        desc_first: false,
        nulls_clause: false,
    },
    numeric: Numeric {
        int_div: IntDivision::Truncating,
        signed_zero: SignedZero::Normalized,
        overflow: Overflow::Unverified,
        narrow_arith_fails_bits: 16,
        float_to_int: FloatToInt::Unverified,
        sum_int: NType::Int {
            bits: 32,
            signed: true,
        },
        sum_bigint: NType::Int {
            bits: 64,
            signed: true,
        },
        avg_int: AvgRule::Unverified,
        decimal_to_float: Rounding::Unverified,
        div_by_zero: DivByZero::Error,
        text_to_int: TextToInt::Unverified,
        ieee_double: false,
    },
    temporal: Temporal {
        current_zone: Zone::Server,
        date_trunc: UNVERIFIED,
    },
    regex: RegexFlavor {
        name: "none",
        unit: TextUnit::Utf16CodeUnit,
        dollar: Dollar::EndOnly,
        backtracks: true,
        ci_extra_folds: &[],
        ci: RegexCi::Unverified,
        end_of_text: None,
    },
    queries: QueryRules {
        keeps_inner_order: false,
        order_by_alias: AliasRule::AliasFirst,
        order_by_alias_in_expression: AliasRule::Unverified,
        order_by_ambiguous_fails: true,
        group_by_alias: AliasRule::NotAllowed,
        having_alias: AliasRule::NotAllowed,
        bare_param_key_is_position: false,
        default_frame: Frame::Unverified,
        min_max_bool: false,
        full_join_any_condition: false,
        comma_join: CommaJoin::Unverified,
        grouped_count_distinct: true,
    },
    params: ParamSyntax {
        dollar: false,
        question: Question::Positional,
        named: false,
        text_cast: NType::Text {
            max_units: None,
            fixed: false,
        },
    },
    functions: &FUNCTIONS,
    checks: Checks {
        invalid_number_fails: false,
    },
    wording: Wording {
        float64: "FLOAT",
        narrow_int: None,
    },
};

const INT: FnResult = FnResult::Type(NType::Int {
    bits: 32,
    signed: true,
});

const BIGINT: FnResult = FnResult::Type(NType::Int {
    bits: 64,
    signed: true,
});

const TEXT: FnResult = FnResult::Type(NType::Text {
    max_units: None,
    fixed: false,
});

/// A type no rule reads as known (`DATETRUNC` of a `DATE`, unverified): opaque.
const UNVERIFIED: NType = NType::Opaque(String::new());

/// SQL Server's functions (`COUNT`, `YEAR`, `MONTH` and `DAY` give an `INT`, `ROW_NUMBER`,
/// `RANK` and `DENSE_RANK` a `BIGINT`). No `SUM` (of an `INT` an `INT`, failing where DuckDB
/// returns a value), `AVG` (of integers an integer), `LEN` (trailing spaces left out),
/// `DATETRUNC`, `DATEDIFF` or regular expressions: each declines.
static FUNCTIONS: [FunctionFact; 14] = [
    // `count-star`, `count-column`: an `INT`.
    FunctionFact {
        id: FnId::Count,
        names: &["COUNT"],
        args: &[ArgKind::Any],
        result: INT,
        edges: &[],
    },
    // Written `COUNT(DISTINCT x)` (`count-distinct`).
    FunctionFact {
        id: FnId::CountDistinct,
        names: &[],
        args: &[ArgKind::Any],
        result: INT,
        edges: &[],
    },
    // No `BIT` (`boolean-min-max`).
    FunctionFact {
        id: FnId::Min,
        names: &["MIN"],
        args: &[ArgKind::Any],
        result: FnResult::Argument,
        edges: &[Edge::NoBoolean],
    },
    FunctionFact {
        id: FnId::Max,
        names: &["MAX"],
        args: &[ArgKind::Any],
        result: FnResult::Argument,
        edges: &[Edge::NoBoolean],
    },
    // `trim`, `varchar-trim-like`: spaces only.
    FunctionFact {
        id: FnId::Trim,
        names: &["TRIM"],
        args: &[ArgKind::Text],
        result: TEXT,
        edges: &[Edge::SpacesOnly, Edge::NullPropagates],
    },
    // Beyond ASCII unverified (`upper-*`).
    FunctionFact {
        id: FnId::Upper,
        names: &["UPPER"],
        args: &[ArgKind::Text],
        result: TEXT,
        edges: &[Edge::Unverified],
    },
    // Beyond ASCII unverified (`lower-*`).
    FunctionFact {
        id: FnId::Lower,
        names: &["LOWER"],
        args: &[ArgKind::Text],
        result: TEXT,
        edges: &[Edge::Unverified],
    },
    // `year`: an `INT`.
    FunctionFact {
        id: FnId::Year,
        names: &["YEAR"],
        args: &[ArgKind::Date],
        result: INT,
        edges: &[Edge::NullPropagates],
    },
    // Unprobed (`year` runs YEAR only).
    FunctionFact {
        id: FnId::Month,
        names: &["MONTH"],
        args: &[ArgKind::Date],
        result: INT,
        edges: &[Edge::NullPropagates],
    },
    // Unprobed (`year` runs YEAR only).
    FunctionFact {
        id: FnId::Day,
        names: &["DAY"],
        args: &[ArgKind::Date],
        result: INT,
        edges: &[Edge::NullPropagates],
    },
    // `window-row-number*`.
    FunctionFact {
        id: FnId::RowNumber,
        names: &["ROW_NUMBER"],
        args: &[],
        result: BIGINT,
        edges: &[],
    },
    // `window-rank`.
    FunctionFact {
        id: FnId::Rank,
        names: &["RANK"],
        args: &[],
        result: BIGINT,
        edges: &[],
    },
    FunctionFact {
        id: FnId::DenseRank,
        names: &["DENSE_RANK"],
        args: &[],
        result: BIGINT,
        edges: &[],
    },
    // `coalesce`, `decimal-case-coalesce`.
    FunctionFact {
        id: FnId::Coalesce,
        names: &["COALESCE"],
        args: &[ArgKind::Any],
        result: FnResult::Argument,
        edges: &[],
    },
];

/// The [`NType`] of a SQL Server column of type `name`: a `CAST`'s spelling or the probe
/// executor's spelling of `INFORMATION_SCHEMA.COLUMNS` (case and surrounding spaces ignored, a
/// text length or `MAX` too).
pub(crate) fn column_type(name: &str) -> NType {
    let name = name.trim().to_ascii_uppercase();
    let (base, args) = match name.split_once('(') {
        Some((base, rest)) => (base.trim(), rest.trim().strip_suffix(')').map(str::trim)),
        None => (name.as_str(), None),
    };
    let int = |bits| NType::Int { bits, signed: true };
    let opaque = || NType::Opaque(name.clone());
    match (base, args) {
        ("TINYINT", None) => NType::Int {
            bits: 8,
            signed: false,
        },
        ("SMALLINT", None) => int(16),
        ("INT" | "INTEGER", None) => int(32),
        ("BIGINT", None) => int(64),
        ("REAL", None) => NType::Float { bits: 32 },
        ("FLOAT" | "DOUBLE PRECISION", None) => NType::Float { bits: 64 },
        ("FLOAT", Some(n)) => match n.parse::<u8>() {
            Ok(1..=24) => NType::Float { bits: 32 },
            Ok(25..=53) => NType::Float { bits: 64 },
            _ => opaque(),
        },
        ("DECIMAL" | "NUMERIC", None) => NType::Decimal {
            precision: Some(18),
            scale: Some(0),
        },
        ("DECIMAL" | "NUMERIC", Some(args)) => match decimal_args(args) {
            Some((precision, scale)) => NType::Decimal {
                precision: Some(precision),
                scale: Some(scale),
            },
            None => opaque(),
        },
        ("VARCHAR" | "NVARCHAR", _) => NType::Text {
            max_units: None,
            fixed: false,
        },
        ("CHAR" | "NCHAR", None) => NType::Text {
            max_units: Some(1),
            fixed: true,
        },
        ("CHAR" | "NCHAR", Some(n)) => match n.parse() {
            Ok(n) => NType::Text {
                max_units: Some(n),
                fixed: true,
            },
            Err(_) => opaque(),
        },
        ("DATE", None) => NType::Date,
        ("TIME", None) => NType::Time,
        ("TIME", Some(p)) => match p.parse::<u8>() {
            Ok(0..=7) => NType::Time,
            _ => opaque(),
        },
        ("DATETIME2", None) => NType::Timestamp { frac_digits: 7 },
        ("DATETIME2", Some(p)) => match p.parse::<u8>() {
            Ok(p) if p <= 7 => NType::Timestamp { frac_digits: p },
            _ => opaque(),
        },
        _ => opaque(),
    }
}

/// `p` or `p, s` of `DECIMAL(p, s)`: a precision of 1 to 38 and a scale of at most it.
fn decimal_args(args: &str) -> Option<(u8, u8)> {
    let mut parts = args.split(',').map(|p| p.trim().parse::<u8>());
    let precision = parts.next()?.ok()?;
    let scale = match parts.next() {
        Some(s) => s.ok()?,
        None => 0,
    };
    if parts.next().is_some() || !(1..=38).contains(&precision) || scale > precision {
        return None;
    }
    Some((precision, scale))
}

/// The type SQL Server compares an `a` with a `b` in (see [`SQLSERVER`]).
fn coerce(a: &NType, b: &NType) -> Option<NType> {
    use NType::*;
    Some(match (a, b) {
        (Int { bits, signed }, Int { bits: c, signed: t }) => join_ints((*bits, *signed), (*c, *t)),
        (Int { bits, .. }, Float { bits: 64 }) | (Float { bits: 64 }, Int { bits, .. })
            if *bits <= 32 =>
        {
            Float { bits: 64 }
        }
        (Float { bits: 64 }, Float { bits: 64 }) => Float { bits: 64 },
        (Int { bits, signed }, Decimal { precision, scale })
        | (Decimal { precision, scale }, Int { bits, signed }) => {
            return int_with_decimal(*bits, *signed, *precision, *scale)
        }
        (
            Decimal {
                precision: p,
                scale: s,
            },
            Decimal {
                precision: q,
                scale: t,
            },
        ) => return join_decimals((*p, *s), (*q, *t)),
        (
            Text {
                max_units: x,
                fixed: false,
            },
            Text {
                max_units: y,
                fixed: false,
            },
        ) => Text {
            max_units: longer(*x, *y),
            fixed: false,
        },
        (Date, Date) => Date,
        (Time, Time) => Time,
        (Date, Timestamp { frac_digits }) | (Timestamp { frac_digits }, Date) => Timestamp {
            frac_digits: *frac_digits,
        },
        (Timestamp { frac_digits: x }, Timestamp { frac_digits: y }) => Timestamp {
            frac_digits: *x.max(y),
        },
        _ => return None,
    })
}
