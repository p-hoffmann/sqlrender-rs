//! [`POSTGRESQL`]: what PostgreSQL's SQL means.
//!
//! ## What PostgreSQL does differently
//!
//! - Text: a `UTF8` database orders text by its default collation (the server's locale), which
//!   is not a code point order; `COLLATE "C"` orders by bytes, which in UTF-8 is by code point
//!   (DuckDB's order). Equality is binary under the default (deterministic) collation.
//! - `NULL`s sort last ascending, first descending (as the largest value).
//! - `/` of two integers truncates, `/` by zero is an error; `sum` of `SMALLINT` or `INTEGER`
//!   is a `BIGINT` (of a `BIGINT` a `NUMERIC`); `avg` of integers is a `NUMERIC`; `EXTRACT`
//!   gives a `NUMERIC`.
//! - Parameters are `$n` only; an unquoted name is folded to lower case.
//! - `min` and `max` take no `BOOLEAN` (`bool_and`, `bool_or` are not mapped).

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

/// PostgreSQL (a `UTF8` database). Each fact is unverified until the probes of the pairs
/// duckdb>postgresql, postgresql>duckdb, hana>postgresql and postgresql>hana pin it (probe ids
/// are in `fixtures/probes/probes.jsonl`, run by `probes.yml`; a probe that fails on a fact
/// changes the fact). The probes that pin each:
///
/// - `column_type`: PostgreSQL's type names as a `CAST` writes them and as
///   `information_schema.columns.data_type` gives them (`integer`, `character varying`,
///   `timestamp without time zone`, `double precision`, …); `NUMERIC` without a precision an
///   unbounded decimal (the catalog gives none); `CHAR(n)` padded text; every other type opaque,
///   `REAL` and `TIME` too: no probe reads or casts to them on PostgreSQL (the table `types` is
///   not seeded there), so they decline. `SMALLINT` rests on `cast-integer-to-smallint-bounds`,
///   `VARCHAR(n)` on the seed's own columns (`texts`, `persons`, …). `types`: the names a
///   `CAST` may write (`select-star`, `select-columns-alias`, `cast-*`).
/// - `coerce`: integers to the wider; an integer and a `DOUBLE PRECISION` to `DOUBLE
///   PRECISION` (`where-double-vs-int-literal`, `param-int-double`); `DOUBLE PRECISION` with
///   `DOUBLE PRECISION` (`signed-zero-multiply`); an integer and a decimal to a decimal
///   (`where-int-vs-negative-decimal`); a `DATE` and a `TIMESTAMP` to the `TIMESTAMP` of the
///   date's midnight (`date-eq-timestamp`, `date-lt-timestamp`); unpadded text with unpadded
///   text. Unverified, so `None`: `REAL` with anything (the `real-*` probes read the table
///   `types`, which is not seeded on PostgreSQL), a decimal with a float
///   (`where-double-vs-decimal-literal-eq`), text with anything else (`date-vs-str-literal`,
///   `str-vs-int-literal`), padded text.
/// - `literals`: any UTF-8 string (`str-eq-unicode`, `str-eq-cjk`), `BIGINT` integers
///   (`bigint-literal`), decimals of up to 1000 digits (held as 255, more than any other
///   engine's limit), `DATE` and `TIMESTAMP` literals (`date-literal`,
///   `timestamp-literal-typed`).
/// - `identifiers`: unquoted names folded to lower case, quoted ones matched exactly
///   (`identifier-case`, `identifier-case-upper`).
/// - `text.order` the default collation (`order-text`, `order-text-non-bmp`, `str-col-lt-col`),
///   not a code point order; `text.collations`: `COLLATE "C"` orders by code point (UTF-8
///   bytes: the same probes, through `Rewrite::Collate`, and `text-rank-order`);
///   `text.equality` binary
///   (`str-eq-is-case-sensitive`, `str-eq-trailing-space`, `text-group-by-non-bmp`,
///   `text-distinct-non-bmp`); `text.unit` and `_` a code point (`length-substring-non-bmp`,
///   `like-underscore-non-bmp`); `\` the default `LIKE` escape (`like-backslash`); case
///   mapping unverified (`upper-*`, `lower-*`), of printable ASCII too (`ascii_case`:
///   `lower-ascii`, `lower-ascii-where` have not run on PostgreSQL); no limit on text
///   parameters; how long a `||` may grow is not probed (`concat_units`).
/// - `nulls`: last ascending, first descending; `NULLS FIRST` and `NULLS LAST` read
///   (`order-nulls-asc`, `order-nulls-desc`).
/// - `numeric`: `/` of integers truncates (`int-division`); -0.0 kept (`signed-zero-select`,
///   `signed-zero-multiply`); `/` by zero an error
///   (`int-division-by-zero`: [22012] division by zero on pair duckdb>postgresql); integer
///   overflow unverified (`smallint-arithmetic` reads the table `types`, which is not seeded
///   on PostgreSQL); `+`, `-`, `*`, unary `-` of a `SMALLINT` taken to fail past 16 bits
///   (PostgreSQL's documented `smallint out of range`; no probe runs it on these pairs: the
///   fact only declines); a float cast to an integer unverified (`cast-double-to-integer`);
///   `sum` of integers of at most 32 bits a `BIGINT` (`sum-int-type`), of a `BIGINT` a
///   `NUMERIC` (PostgreSQL's documented result type; the fact only declines: `sum-bigint`);
///   `avg` of integers a `NUMERIC` (`avg-int`); a `NUMERIC` cast to `DOUBLE PRECISION`
///   unverified (`decimal-as-double` returns no cast to it, `real-cast-double` and
///   `tinyint-cast` are not run on PostgreSQL); `CAST` of text to an integer unverified
///   (`text_to_int`: the `text-int-cast-*` probes have not run on PostgreSQL); `DOUBLE
///   PRECISION` as IEEE 754 unverified (`ieee_double`: `int-divide-by-column`,
///   `decimal-times-int-divide` have not run on PostgreSQL).
/// - `temporal`: `current_date` in the session's time zone (`current-date`); `date_trunc` of a
///   `DATE` a `TIMESTAMP WITH TIME ZONE` (the date's midnight in the session's time zone:
///   `date-trunc-year`, `date-trunc-output` returned it where DuckDB returns a `TIMESTAMP`),
///   a type no other engine has: opaque, so it is never returned, compared or computed with.
/// - `regex`: Henry Spencer's ARE (`regexp_like`, `~`): a code point per `.` (`regexp-dot`),
///   `$` at the end only (`regexp-dollar`), no backtracking blow-up
///   (`regexp-group-quantifiers`, `regexp-two-unbounded`); case-insensitive matching unverified
///   (`regexp-kelvin-i`, `regexp-long-s-i`, `regexp-dotted-i`); its end-of-text escape is not
///   probed (`end_of_text`).
/// - `queries`: no order kept from a `WITH` query or derived table (`inner-order-derived-where`,
///   `inner-order-d2e-shape`); a bare `ORDER BY` name reads the alias first
///   (`alias-order-by-shadows-column`) and is an error where two output columns have it
///   (`alias-order-by-star`), a name inside an `ORDER BY` expression the column
///   (`alias-order-by-expression-shadow`); `GROUP BY` the column first
///   (`alias-group-by-shadows-column`, `alias-group-by-alias`); no alias in `HAVING`
///   (`alias-having-alias`, `alias-having-shadows-column`); a parameter is never a position
///   (`param-order-by`, `param-group-by`); the default frame `RANGE … CURRENT ROW` with peers
///   (`window-count-running-ties`, `window-count-default-frame-explicit`); no `min` or `max`
///   of a `BOOLEAN` (`boolean-min-max`); a `FULL JOIN` only on a merge- or hash-joinable
///   condition (`full-join-non-equi`, `full-join-subquery-in-on`: [0A000] FULL JOIN is only
///   supported with merge-joinable or hash-joinable join conditions; `full-join-on-constant`,
///   `full-join-condition-on-one-side` run); how a comma list mixed with `JOIN` groups is
///   unverified (`comma_join`: the `comma-*` probes have not run on PostgreSQL).
/// - `params`: `$n` only (no `?`, no named parameters); a text parameter `TEXT`.
/// - `functions`: `count`, `sum`, `avg`, `min`, `max`, `trim`, `upper`, `lower` (unverified),
///   `date_trunc`, `EXTRACT(YEAR | MONTH | DAY FROM d)` (a `NUMERIC`), `regexp_like` and `~`,
///   `row_number`, `rank`, `dense_rank`, `coalesce`.
/// - `checks`: whether a cast of `'x…'` to an integer fails is not probed on PostgreSQL, so no
///   check is written for it.
/// - `wording`: `DOUBLE PRECISION`; no integer holds fewer values than another engine sees in
///   it.
pub(crate) static POSTGRESQL: EngineSemantics = EngineSemantics {
    engine: Engine::PostgreSql,
    display: "PostgreSQL",
    column_type,
    types: &[
        "SMALLINT",
        "INTEGER",
        "BIGINT",
        "NUMERIC",
        "DOUBLE PRECISION",
        "VARCHAR",
        "TEXT",
        "BOOLEAN",
        "DATE",
        "TIMESTAMP",
    ],
    coerce,
    literals: Literals {
        string_ascii_only: false,
        max_int_bits: 64,
        max_decimal_digits: u8::MAX,
        date: true,
        timestamp: true,
    },
    identifiers: Identifiers {
        unquoted: Fold::Lower,
        quoted: Match::Exact,
    },
    text: TextSemantics {
        order: TextOrder::Collation("default"),
        equality: TextEquality::Binary,
        unit: TextUnit::CodePoint,
        like: LikeRules {
            underscore: TextUnit::CodePoint,
            default_escape: Escape::Backslash,
        },
        case_map: CaseMap::Unverified,
        collations: &[("C", TextOrder::CodePoint)],
        max_param_units: None,
        ascii_case: false,
        concat_units: None,
        // `VARCHAR` and `TEXT` are unbounded; an explicit cast to `VARCHAR(n)` cuts to `n`.
        cast: TextCast::WholeWithoutLength,
        empty_is_null: false,
    },
    nulls: NullOrder {
        asc_first: false,
        desc_first: true,
        nulls_clause: true,
    },
    numeric: Numeric {
        int_div: IntDivision::Truncating,
        signed_zero: SignedZero::Preserved,
        overflow: Overflow::Unverified,
        narrow_arith_fails_bits: 16,
        fixed_width_ints: true,
        float_to_int: FloatToInt::Unverified,
        sum_int: NType::Int {
            bits: 64,
            signed: true,
        },
        sum_bigint: NType::Decimal {
            precision: None,
            scale: None,
        },
        avg_int: AvgRule::Decimal,
        decimal_to_float: Rounding::Unverified,
        div_by_zero: DivByZero::Error,
        text_to_int: TextToInt::Unverified,
        ieee_double: false,
    },
    temporal: Temporal {
        current_zone: Zone::Session,
        date_trunc: TIMESTAMPTZ,
    },
    regex: RegexFlavor {
        name: "ARE",
        unit: TextUnit::CodePoint,
        dollar: Dollar::EndOnly,
        backtracks: false,
        ci_extra_folds: &[],
        ci: RegexCi::Unverified,
        end_of_text: None,
    },
    queries: QueryRules {
        keeps_inner_order: false,
        order_by_alias: AliasRule::AliasFirst,
        order_by_alias_in_expression: AliasRule::ColumnFirst,
        order_by_ambiguous_fails: true,
        group_by_alias: AliasRule::ColumnFirst,
        having_alias: AliasRule::NotAllowed,
        bare_param_key_is_position: false,
        default_frame: Frame::RangeToCurrentRow,
        min_max_bool: false,
        full_join_any_condition: false,
        comma_join: CommaJoin::Unverified,
    },
    params: ParamSyntax {
        dollar: true,
        question: Question::None,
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
        float64: "DOUBLE PRECISION",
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

/// `TIMESTAMP WITH TIME ZONE`, `date_trunc`'s result: opaque (a static holds no name for it).
const TIMESTAMPTZ: NType = NType::Opaque(String::new());

/// A `NUMERIC` of unknown precision and scale.
const NUMERIC: FnResult = FnResult::Type(NType::Decimal {
    precision: None,
    scale: None,
});

/// PostgreSQL's functions (`count`, `row_number`, `rank` and `dense_rank` give a `BIGINT`,
/// `sum` of integers of at most 32 bits a `BIGINT`, `avg` of integers and `EXTRACT` a
/// `NUMERIC`).
static FUNCTIONS: [FunctionFact; 18] = [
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
    // `sum-int-type`; of a `BIGINT` a `NUMERIC` (`Numeric::sum_bigint`).
    FunctionFact {
        id: FnId::Sum,
        names: &["sum"],
        args: &[ArgKind::Integer],
        result: BIGINT,
        edges: &[],
    },
    // `avg-int`: a `NUMERIC`.
    FunctionFact {
        id: FnId::Avg,
        names: &["avg"],
        args: &[ArgKind::Integer],
        result: NUMERIC,
        edges: &[],
    },
    // No `BOOLEAN` (`boolean-min-max`).
    FunctionFact {
        id: FnId::Min,
        names: &["min"],
        args: &[ArgKind::Any],
        result: FnResult::Argument,
        edges: &[Edge::NoBoolean],
    },
    FunctionFact {
        id: FnId::Max,
        names: &["max"],
        args: &[ArgKind::Any],
        result: FnResult::Argument,
        edges: &[Edge::NoBoolean],
    },
    // `trim`, `varchar-trim-like`: spaces only.
    FunctionFact {
        id: FnId::Trim,
        names: &["trim"],
        args: &[ArgKind::Text],
        result: TEXT,
        edges: &[Edge::SpacesOnly, Edge::NullPropagates],
    },
    // Beyond ASCII unverified (`upper-*`).
    FunctionFact {
        id: FnId::Upper,
        names: &["upper"],
        args: &[ArgKind::Text],
        result: TEXT,
        edges: &[Edge::Unverified],
    },
    // Beyond ASCII unverified (`lower-*`).
    FunctionFact {
        id: FnId::Lower,
        names: &["lower"],
        args: &[ArgKind::Text],
        result: TEXT,
        edges: &[Edge::Unverified],
    },
    // Written `EXTRACT(YEAR FROM d)`, a `NUMERIC` (`year`, `seconddate-cast-date`).
    FunctionFact {
        id: FnId::Year,
        names: &[],
        args: &[ArgKind::Date],
        result: NUMERIC,
        edges: &[Edge::NullPropagates],
    },
    // Written `EXTRACT(MONTH FROM d)` (`month`).
    FunctionFact {
        id: FnId::Month,
        names: &[],
        args: &[ArgKind::Date],
        result: NUMERIC,
        edges: &[Edge::NullPropagates],
    },
    // Written `EXTRACT(DAY FROM d)` (`day`).
    FunctionFact {
        id: FnId::Day,
        names: &[],
        args: &[ArgKind::Date],
        result: NUMERIC,
        edges: &[Edge::NullPropagates],
    },
    // `date-trunc-year`, `date-trunc-output`: a `TIMESTAMP WITH TIME ZONE` (opaque).
    FunctionFact {
        id: FnId::DateTrunc,
        names: &["date_trunc"],
        args: &[ArgKind::Unit, ArgKind::Date],
        result: FnResult::Type(TIMESTAMPTZ),
        edges: &[Edge::Units(&["year", "month", "day"]), Edge::NullPropagates],
    },
    // `regexp_like(s, pattern[, flags])` and `s ~ pattern` (`regexp-*`).
    FunctionFact {
        id: FnId::RegexpMatch,
        names: &["regexp_like", "~"],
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
];

/// The [`NType`] of a PostgreSQL column of type `name`: a `CAST`'s spelling or
/// `information_schema.columns.data_type` (case, surrounding spaces and a `VARCHAR` length
/// ignored).
pub(crate) fn column_type(name: &str) -> NType {
    let name = name.trim().to_ascii_uppercase();
    let (base, args) = match name.split_once('(') {
        Some((base, rest)) => (base.trim(), rest.trim().strip_suffix(')')),
        None => (name.as_str(), None),
    };
    let int = |bits| NType::Int { bits, signed: true };
    match (base, args) {
        ("SMALLINT" | "INT2", None) => int(16),
        ("INTEGER" | "INT" | "INT4", None) => int(32),
        ("BIGINT" | "INT8", None) => int(64),
        ("DOUBLE PRECISION" | "FLOAT8" | "FLOAT", None) => NType::Float { bits: 64 },
        ("NUMERIC" | "DECIMAL", None) => NType::Decimal {
            precision: None,
            scale: None,
        },
        ("NUMERIC" | "DECIMAL", Some(args)) => match decimal_args(args) {
            Some((precision, scale)) => NType::Decimal {
                precision: Some(precision),
                scale: Some(scale),
            },
            None => NType::Opaque(name.clone()),
        },
        ("VARCHAR" | "CHARACTER VARYING" | "TEXT", _) => NType::Text {
            max_units: None,
            fixed: false,
        },
        ("CHAR" | "CHARACTER" | "BPCHAR", args) => NType::Text {
            max_units: match args {
                None => Some(1),
                Some(n) => match n.trim().parse() {
                    Ok(n) => Some(n),
                    Err(_) => return NType::Opaque(name.clone()),
                },
            },
            fixed: true,
        },
        ("BOOLEAN" | "BOOL", None) => NType::Bool,
        ("DATE", None) => NType::Date,
        ("TIMESTAMP" | "TIMESTAMP WITHOUT TIME ZONE", None) => NType::Timestamp { frac_digits: 6 },
        ("TIMESTAMP", Some(p)) => match p.trim().parse::<u8>() {
            Ok(p) if p <= 6 => NType::Timestamp { frac_digits: p },
            _ => NType::Opaque(name.clone()),
        },
        _ => NType::Opaque(name.clone()),
    }
}

/// `p` or `p, s` of `NUMERIC(p, s)`: a precision of 1 to 38 (the decimals the rules size) and
/// a scale of at most it.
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

/// The type PostgreSQL compares an `a` with a `b` in (see [`POSTGRESQL`]).
fn coerce(a: &NType, b: &NType) -> Option<NType> {
    use NType::*;
    Some(match (a, b) {
        (Int { bits, signed }, Int { bits: c, signed: t }) => join_ints((*bits, *signed), (*c, *t)),
        (Int { .. }, Float { bits: 64 }) | (Float { bits: 64 }, Int { .. }) => Float { bits: 64 },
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
