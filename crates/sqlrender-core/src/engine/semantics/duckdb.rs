//! [`DUCKDB`]: what DuckDB's SQL means.
//!
//! ## What DuckDB sees of a HANA table
//!
//! DuckDB reads a HANA table through trex's HANA scan, which gives each column a DuckDB type:
//! `TINYINT` and `SMALLINT` → `SMALLINT`, `INTEGER`, `BIGINT`, `REAL` → `FLOAT`, `DOUBLE`,
//! `DECIMAL` and `SMALLDECIMAL` → `DOUBLE`, `BOOLEAN`, and everything else, `DATE`, `TIME`,
//! `SECONDDATE` and `TIMESTAMP` included, → `VARCHAR` (temporals as ISO text, a `TIMESTAMP`
//! with all its digits but trailing fractional zeros). A translation computes what DuckDB
//! computes on those types; a change to that mapping must change the view
//! (`engine::types::views::TREX_HANA_SCAN`).
//!
//! DuckDB compares a `DATE` with a `TIMESTAMP` as the `TIMESTAMP` of its midnight, and a
//! `FLOAT` with a literal as `FLOAT`. It orders `VARCHAR` by its UTF-8 bytes (code points).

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

/// DuckDB. Each fact, and what justifies it (probe ids are in
/// `fixtures/duckdb_to_hana/probes.jsonl`; `mod.rs` is `ast/exact/mod.rs`, whose
/// sections are named in quotes):
///
/// - `column_type`: DuckDB's type names and aliases (`TINYINT` … `UHUGEINT`, `FLOAT` 32 bits,
///   `DECIMAL` without a width `DECIMAL(18,3)`, `VARCHAR(n)` unbounded, `TIMESTAMP` 6
///   fractional digits); every other type (`TIMESTAMPTZ`, lists, …) is opaque. `types`: the
///   canonical names of those types.
/// - `coerce`: integers to the wider (a signed and an unsigned one to a signed type that holds
///   both); an integer and a `DOUBLE` to `DOUBLE` (`where-double-vs-int-literal`,
///   `param-int-double`); `FLOAT` with `FLOAT` (`real-compare-columns`); an integer and a
///   decimal to a decimal holding both (`where-int-vs-negative-decimal`); a `DATE` and a
///   `TIMESTAMP` to the `TIMESTAMP` of the date's midnight (`date-trunc-where`); text with
///   text. Unverified, so `None`: `FLOAT` with an integer or a `DOUBLE`
///   (`real-vs-literal` declines), a decimal with a float
///   (`where-double-vs-decimal-literal-eq` declines), text with anything else
///   (`timestamp-literal-typed`, `date-vs-str-literal` decline).
/// - `literals`: any UTF-8 string, `BIGINT` integers, decimals of 38 digits, `DATE` and
///   `TIMESTAMP` literals (DuckDB's reader).
/// - `identifiers`: every name matched ignoring case, quoted or not (`mod.rs` "Names";
///   `identifier-case`, `identifier-case-upper`).
/// - `text.order` by code point (UTF-8 bytes; `order-text`, `order-text-non-bmp`,
///   `text-rank-order`); `text.equality` binary (`str-eq-is-case-sensitive`,
///   `str-eq-trailing-space`, `text-group-by-non-bmp`, `text-distinct-non-bmp`); `text.unit`
///   and `_` a code point (`length-substring-non-bmp`, `like-underscore-non-bmp`); `\` as a
///   default `LIKE` escape unverified (`like-backslash`, `expr.rs` `like`); `upper` and `lower`
///   utf8proc's simple mapping one code point at a time (`mod.rs` "Case mapping",
///   `upper-sharp-s`), printable ASCII `A`–`Z` to `a`–`z` and the rest as it is
///   (`ascii_case`: `lower-ascii`, `lower-ascii-where`); no collation named; no limit on text
///   parameters; how long a `||` may grow is not probed (`concat_units`: DuckDB is no target).
/// - `nulls`: last in both directions (`mod.rs` "Order"; `order-nulls-asc`,
///   `order-nulls-desc`); `NULLS FIRST` and `NULLS LAST` read (pair hana>duckdb writes one on
///   every order item: `order-nulls-asc`, `order-nulls-desc`).
/// - `numeric`: `/` of integers is a `DOUBLE` (`int-division`; polyglot's
///   `normalization/duckdb_to_hana.rs`); -0.0 kept (`signed-zero-*`); integer overflow an
///   error (`mod.rs` "Errors"; DuckDB computes `+`, `-`, `*`, unary `-` of an integer column
///   in its type and raises "Out of Range Error: Overflow …" past it, which the probes show for
///   8 bits on pair hana>duckdb below; a narrowing `CAST` raises a conversion error; a source
///   error fails a probe run, so none runs one from DuckDB: the `Exact` error policy, source
///   error ⇒ any target result, rests on it, `Pair::overflows_alike`); `+`, `-`, `*`, unary `-`
///   of 8-bit integers computed in their type, failing
///   past it (DuckDB as the target, probes run 51179945098: `tinyint-negate`, `tinyint-subtract`,
///   `tinyint-add-columns`, `tinyint-multiply` raise "Out of Range Error: Overflow … UINT8"
///   where HANA returns a value); a float cast to an integer unverified (polyglot's
///   normalization says it rounds; `cast-double-to-integer` declines); `sum` of integers a
///   `HUGEINT`, of a `BIGINT` too
///   (`expr.rs` `E::Sum`, `sum-int-type`, `sum-bigint`); `avg` of integers of at most 32 bits the `DOUBLE`
///   sum over the `DOUBLE` count (`expr.rs` `E::Avg`, `avg-int`; wider ones are averaged in
///   `long double`); a `DECIMAL` read through trex's scan correctly rounded to `DOUBLE`
///   (`mod.rs` "Errors", `decimal-as-double`); `/` by zero `NULL` (`int-division-by-zero`:
///   pair duckdb>postgresql returned DuckDB's rows where PostgreSQL raised [22012] division by
///   zero); `CAST` of text to an integer lenient (`mod.rs`
///   "Text to integer": `' 12'`, `'+12'`, `'012'`, `'1.5'`, `'-0'`, `'1e2'` read as integers;
///   `text-int-cast-space`, `text-int-cast-plus`, `text-int-cast-leading-zero`,
///   `text-int-cast-decimal`, `text-int-cast-minus-zero`, `text-int-cast-exponent`, and the
///   canonical text as its integer: `text-int-cast-canonical`); `DOUBLE` IEEE 754
///   (`ieee_double`: `int-divide-by-column`, `decimal-times-int-divide`; `mod.rs` "Division":
///   an integral `DECIMAL` converts exactly within ±2^53).
/// - `temporal`: `current_date` in the session's time zone (`current-date`); `date_trunc` of a
///   `DATE` a `TIMESTAMP` (`date-trunc-year`, `date-trunc-output`).
/// - `regex`: RE2: a code point per `.` (`regexp-dot`), `$` at the end only
///   (`regexp-dollar`), linear (no backtracking), `'i'` folding `k` to U+212A and `s` to U+017F
///   and no other ASCII letter beyond ASCII (`mod.rs` "Regular expressions";
///   `regexp-kelvin-i`, `regexp-long-s-i`, `regexp-dotted-i`, `regexp-dotless-i-*`,
///   `regexp-sharp-s-i`); its end-of-text escape is not probed (`end_of_text`: DuckDB is no
///   target).
/// - `queries`: a `WITH` query's or derived table's order kept (`mod.rs` "Inner order";
///   `inner-order-derived-where`, `inner-order-d2e-shape`); a bare `ORDER BY` name reads the
///   alias first (`alias-order-by-shadows-column`), even where `*` has a column of its name
///   (`alias-order-by-star`), and the column first inside an expression
///   (`alias-order-by-expression-shadow`), `GROUP BY` and `HAVING` the column first
///   (`alias-group-by-shadows-column`, `alias-having-shadows-column`; `mod.rs` "Select-list
///   aliases"); a bare parameter key may be a position (`param-order-by`, `param-group-by`;
///   `expr.rs` `parameter_key`); the default frame `RANGE … CURRENT ROW` with peers
///   (`window-count-running-ties`, `window-count-default-frame-explicit`); `min`/`max` of a
///   `BOOLEAN` (`boolean-min-max` runs on DuckDB); a `FULL JOIN` on any condition
///   (`full-join-non-equi`, `full-join-subquery-in-on` run on DuckDB); a comma binds looser than
///   `JOIN` (`comma_join`; `mod.rs` "Joins": `comma-before-join`, `comma-before-left-join`,
///   `comma-before-full-join`, `comma-on-reads-earlier-group`).
/// - `params`: `$n`, `?` numbered by its place in the text (`param-question-mark`; `expr.rs`
///   `E::Placeholder`), named `$name` (`mod.rs` "Parameters"); text parameters `VARCHAR`.
/// - `functions`: those `expr.rs` maps (`trim`, `year`, `month`, `day`, `date_trunc`,
///   `date_diff`, `regexp_matches`, the aggregates, `rank`, `dense_rank`, `row_number`,
///   `coalesce`) and `upper`, `lower` (`upper-*`, `lower-*`); `concat`, which skips `NULL`
///   arguments and reads an integer as its text (`mod.rs` "concat";
///   `concat-text-and-integers`, `concat-nested`, `concat-all-null-columns`); `round`, which
///   keeps a `DECIMAL(p, s)` as it is to `s` or more digits (`mod.rs` "Decimal output
///   columns"; `decimal-output-round`).
/// - `checks`: whether a cast of `'x…'` to an integer fails is not probed (DuckDB is no
///   target), so no check is written for it.
/// - `wording`: `DOUBLE`; no integer holds fewer values than another engine sees in it.
pub(crate) static DUCKDB: EngineSemantics = EngineSemantics {
    engine: Engine::DuckDb,
    display: "DuckDB",
    column_type,
    types: &[
        "TINYINT",
        "SMALLINT",
        "INTEGER",
        "BIGINT",
        "HUGEINT",
        "UTINYINT",
        "USMALLINT",
        "UINTEGER",
        "UBIGINT",
        "UHUGEINT",
        "FLOAT",
        "DOUBLE",
        "DECIMAL",
        "VARCHAR",
        "BOOLEAN",
        "DATE",
        "TIME",
        "TIMESTAMP",
        "TIMESTAMP_S",
        "TIMESTAMP_MS",
        "TIMESTAMP_NS",
    ],
    coerce,
    literals: Literals {
        string_ascii_only: false,
        max_int_bits: 64,
        max_decimal_digits: 38,
        date: true,
        timestamp: true,
    },
    identifiers: Identifiers {
        unquoted: Fold::Insensitive,
        quoted: Match::Insensitive,
    },
    text: TextSemantics {
        order: TextOrder::CodePoint,
        equality: TextEquality::Binary,
        unit: TextUnit::CodePoint,
        like: LikeRules {
            underscore: TextUnit::CodePoint,
            default_escape: Escape::Unverified,
        },
        case_map: CaseMap::SimpleCodePoint,
        collations: &[],
        max_param_units: None,
        ascii_case: true,
        concat_units: None,
        // A length is ignored (DuckDB reads `VARCHAR(n)` as `VARCHAR`).
        cast: TextCast::Whole,
        empty_is_null: false,
    },
    nulls: NullOrder {
        asc_first: false,
        desc_first: false,
        nulls_clause: true,
    },
    numeric: Numeric {
        int_div: IntDivision::ToDouble,
        signed_zero: SignedZero::Preserved,
        overflow: Overflow::Error,
        narrow_arith_fails_bits: 8,
        fixed_width_ints: true,
        float_to_int: FloatToInt::Unverified,
        sum_int: NType::Int {
            bits: 128,
            signed: true,
        },
        sum_bigint: NType::Int {
            bits: 128,
            signed: true,
        },
        avg_int: AvgRule::DoubleOfSumOverCount { max_bits: 32 },
        decimal_to_float: Rounding::Correct,
        div_by_zero: DivByZero::Null,
        text_to_int: TextToInt::Lenient,
        ieee_double: true,
    },
    temporal: Temporal {
        current_zone: Zone::Session,
        date_trunc: NType::Timestamp { frac_digits: 6 },
    },
    regex: RegexFlavor {
        name: "RE2",
        unit: TextUnit::CodePoint,
        dollar: Dollar::EndOnly,
        backtracks: false,
        ci_extra_folds: &[('k', '\u{212A}'), ('s', '\u{017F}')],
        ci: RegexCi::Verified,
        end_of_text: None,
    },
    queries: QueryRules {
        keeps_inner_order: true,
        order_by_alias: AliasRule::AliasFirst,
        order_by_alias_in_expression: AliasRule::ColumnFirst,
        order_by_ambiguous_fails: false,
        group_by_alias: AliasRule::ColumnFirst,
        having_alias: AliasRule::ColumnFirst,
        bare_param_key_is_position: true,
        default_frame: Frame::RangeToCurrentRow,
        min_max_bool: true,
        full_join_any_condition: true,
        comma_join: CommaJoin::LooserThanJoin,
    },
    params: ParamSyntax {
        dollar: true,
        question: Question::ByTextPosition,
        named: true,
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
        float64: "DOUBLE",
        narrow_int: None,
    },
};

const BIGINT: FnResult = FnResult::Type(NType::Int {
    bits: 64,
    signed: true,
});

const TEXT: FnResult = FnResult::Type(NType::Text {
    max_units: None,
    fixed: false,
});

/// DuckDB's functions (`ast/exact/expr.rs`; `count`, `sum`, `avg`, `year`, `month`,
/// `day` and `date_diff` give a `BIGINT`, `sum` of integers a `HUGEINT`).
static FUNCTIONS: [FunctionFact; 21] = [
    // `count-star`, `count-column`.
    FunctionFact {
        id: FnId::Count,
        names: &["count"],
        args: &[ArgKind::Any],
        result: BIGINT,
        edges: &[],
    },
    // Written `count(DISTINCT x)` (`count-distinct`).
    FunctionFact {
        id: FnId::CountDistinct,
        names: &[],
        args: &[ArgKind::Any],
        result: BIGINT,
        edges: &[],
    },
    // `sum-int-type`, `sum-bigint`.
    FunctionFact {
        id: FnId::Sum,
        names: &["sum"],
        args: &[ArgKind::Integer],
        result: FnResult::Type(NType::Int {
            bits: 128,
            signed: true,
        }),
        edges: &[],
    },
    // `avg-int`.
    FunctionFact {
        id: FnId::Avg,
        names: &["avg"],
        args: &[ArgKind::Integer],
        result: FnResult::Type(NType::Float { bits: 64 }),
        edges: &[],
    },
    // `min-max-int`, `min-max-date`.
    FunctionFact {
        id: FnId::Min,
        names: &["min"],
        args: &[ArgKind::Any],
        result: FnResult::Argument,
        edges: &[],
    },
    FunctionFact {
        id: FnId::Max,
        names: &["max"],
        args: &[ArgKind::Any],
        result: FnResult::Argument,
        edges: &[],
    },
    // `trim`, `varchar-trim-like`.
    FunctionFact {
        id: FnId::Trim,
        names: &["trim"],
        args: &[ArgKind::Text],
        result: TEXT,
        edges: &[Edge::SpacesOnly, Edge::NullPropagates],
    },
    // `upper-*` (`mod.rs` "Case mapping": utf8proc's simple mapping).
    FunctionFact {
        id: FnId::Upper,
        names: &["upper"],
        args: &[ArgKind::Text],
        result: TEXT,
        edges: &[Edge::NullPropagates],
    },
    // `lower-*`.
    FunctionFact {
        id: FnId::Lower,
        names: &["lower"],
        args: &[ArgKind::Text],
        result: TEXT,
        edges: &[Edge::NullPropagates],
    },
    // `year`, `seconddate-cast-date`.
    FunctionFact {
        id: FnId::Year,
        names: &["year"],
        args: &[ArgKind::Date],
        result: BIGINT,
        edges: &[Edge::NullPropagates],
    },
    FunctionFact {
        id: FnId::Month,
        names: &["month"],
        args: &[ArgKind::Date],
        result: BIGINT,
        edges: &[Edge::NullPropagates],
    },
    FunctionFact {
        id: FnId::Day,
        names: &["day"],
        args: &[ArgKind::Date],
        result: BIGINT,
        edges: &[Edge::NullPropagates],
    },
    // `date-trunc-year`, `date-trunc-where`: a TIMESTAMP at midnight.
    FunctionFact {
        id: FnId::DateTrunc,
        names: &["date_trunc", "datetrunc"],
        args: &[ArgKind::Unit, ArgKind::Date],
        result: FnResult::Type(NType::Timestamp { frac_digits: 6 }),
        edges: &[Edge::Units(&["year", "month", "day"]), Edge::NullPropagates],
    },
    // `date-diff-day`, `timestamp-cast-date-diff`.
    FunctionFact {
        id: FnId::DateDiff,
        names: &["date_diff", "datediff"],
        args: &[ArgKind::Unit, ArgKind::Date, ArgKind::Date],
        result: BIGINT,
        edges: &[
            Edge::Units(&["day", "month", "year"]),
            Edge::CountsBoundaries,
            Edge::NullPropagates,
        ],
    },
    // `regexp-*` (`mod.rs` "Regular expressions").
    FunctionFact {
        id: FnId::RegexpMatch,
        names: &["regexp_matches"],
        args: &[ArgKind::Text, ArgKind::Pattern, ArgKind::Options],
        result: FnResult::Type(NType::Bool),
        edges: &[Edge::NullPropagates],
    },
    // `window-row-number*`.
    FunctionFact {
        id: FnId::RowNumber,
        names: &["row_number"],
        args: &[],
        result: BIGINT,
        edges: &[],
    },
    // `window-rank`.
    FunctionFact {
        id: FnId::Rank,
        names: &["rank"],
        args: &[],
        result: BIGINT,
        edges: &[],
    },
    FunctionFact {
        id: FnId::DenseRank,
        names: &["dense_rank"],
        args: &[],
        result: BIGINT,
        edges: &[],
    },
    // `coalesce`, `decimal-case-coalesce`.
    FunctionFact {
        id: FnId::Coalesce,
        names: &["coalesce"],
        args: &[ArgKind::Any],
        result: FnResult::Argument,
        edges: &[],
    },
    // `concat-text-and-integers`, `concat-nested`, `concat-all-null-columns` (`mod.rs`
    // "concat"): `NULL` arguments skipped (all `NULL`: `''`), an integer as its text.
    FunctionFact {
        id: FnId::Concat,
        names: &["concat"],
        args: &[ArgKind::Any],
        result: TEXT,
        edges: &[Edge::NullSkipped],
    },
    // `round(x, k)`: of a `DECIMAL(p, s)` and `k >= s`, the same value and type
    // (`decimal-output-round`; `mod.rs` "Decimal output columns").
    FunctionFact {
        id: FnId::Round,
        names: &["round"],
        args: &[ArgKind::Any, ArgKind::Integer],
        result: FnResult::Argument,
        edges: &[Edge::NullPropagates],
    },
];

/// The [`NType`] of a DuckDB column of type `name` (case, surrounding spaces and a `VARCHAR`
/// length ignored).
pub(crate) fn column_type(name: &str) -> NType {
    let name = name.trim().to_ascii_uppercase();
    let (base, args) = match name.split_once('(') {
        Some((base, rest)) => (base.trim(), rest.strip_suffix(')')),
        None => (name.as_str(), None),
    };
    let int = |bits, signed| NType::Int { bits, signed };
    match (base, args) {
        ("TINYINT" | "INT1", None) => int(8, true),
        ("SMALLINT" | "INT2" | "SHORT", None) => int(16, true),
        ("INTEGER" | "INT" | "INT4" | "SIGNED", None) => int(32, true),
        ("BIGINT" | "INT8" | "LONG", None) => int(64, true),
        ("HUGEINT" | "INT128", None) => int(128, true),
        ("UTINYINT", None) => int(8, false),
        ("USMALLINT", None) => int(16, false),
        ("UINTEGER", None) => int(32, false),
        ("UBIGINT", None) => int(64, false),
        ("UHUGEINT", None) => int(128, false),
        ("FLOAT" | "FLOAT4" | "REAL", None) => NType::Float { bits: 32 },
        ("DOUBLE" | "FLOAT8", None) => NType::Float { bits: 64 },
        ("DECIMAL" | "NUMERIC", None) => NType::Decimal {
            precision: Some(18),
            scale: Some(3),
        },
        ("DECIMAL" | "NUMERIC", Some(args)) => match decimal_args(args) {
            Some((precision, scale)) => NType::Decimal {
                precision: Some(precision),
                scale: Some(scale),
            },
            None => NType::Opaque(name.clone()),
        },
        ("VARCHAR" | "TEXT" | "STRING" | "CHAR" | "BPCHAR", _) => NType::Text {
            max_units: None,
            fixed: false,
        },
        ("BOOLEAN" | "BOOL" | "LOGICAL", None) => NType::Bool,
        ("DATE", None) => NType::Date,
        ("TIME", None) => NType::Time,
        ("TIMESTAMP" | "DATETIME", None) => NType::Timestamp { frac_digits: 6 },
        ("TIMESTAMP_S", None) => NType::Timestamp { frac_digits: 0 },
        ("TIMESTAMP_MS", None) => NType::Timestamp { frac_digits: 3 },
        ("TIMESTAMP_NS", None) => NType::Timestamp { frac_digits: 9 },
        _ => NType::Opaque(name.clone()),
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

/// The type DuckDB compares an `a` with a `b` in (see [`DUCKDB`]).
fn coerce(a: &NType, b: &NType) -> Option<NType> {
    use NType::*;
    Some(match (a, b) {
        (Int { bits, signed }, Int { bits: c, signed: t }) => join_ints((*bits, *signed), (*c, *t)),
        (Int { .. }, Float { bits: 64 }) | (Float { bits: 64 }, Int { .. }) => Float { bits: 64 },
        (Float { bits: x }, Float { bits: y }) if x == y => Float { bits: *x },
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
        (Text { max_units: x, .. }, Text { max_units: y, .. }) => Text {
            max_units: longer(*x, *y),
            fixed: false,
        },
        (Bool, Bool) => Bool,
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
