//! [`HANA`]: what SAP HANA's SQL means.
//!
//! ## What HANA does differently
//!
//! - Integers: a `TINYINT` is unsigned (0 to 255), a `SMALLINT` on DuckDB. It is compared,
//!   ordered, grouped, returned, divided and cast, but never computed with in its own type
//!   (`+`, `-`, `*`, unary `-`, `sum`, `avg`, a `CASE` or `coalesce` mixing it with other
//!   integers), where HANA may keep the result within 0 to 255.
//! - Floats: a `DOUBLE` compares with integers of up to 32 bits (converted exactly); a
//!   `DECIMAL` column, `DOUBLE` on DuckDB, is cast to `DOUBLE` wherever it is computed or
//!   compared. A `REAL` compares only with `REAL`. HANA returns no -0.0: it gives 0.0 where
//!   DuckDB gives -0.0 (`-x`, `x * y`, `x / y` of a zero and a negative).
//! - Text: `VARCHAR` and `NVARCHAR` are equal alike on both engines but ordered alike only
//!   against ASCII: HANA orders by CESU-8 (UTF-16 code units), which puts U+E000 to U+FFFF
//!   after the characters past U+FFFF. `CHAR`, `NCHAR`, `ALPHANUM`, `SHORTTEXT` and LOBs are
//!   unknown: selected as they are, never compared, grouped or computed.
//! - Temporals: a `DATE`, `TIME`, `SECONDDATE` or `TIMESTAMP` column compares only with a
//!   column of the same type (DuckDB compares their ISO text, which orders as the values do,
//!   HANA the values); against a `TIMESTAMP` or a string literal DuckDB compares text and HANA
//!   chronologically. A `TIMESTAMP` at midnight on DuckDB is a `DATE` on HANA: the same value,
//!   not the same text.
//! - `BOOLEAN` compares with `BOOLEAN`, but has no `MIN` or `MAX`.
//!
//! Consequences the walker draws: a `DECIMAL` column that reaches an output column unchanged
//! is written without the `CAST` (only computing or comparing it needs one); a DuckDB `DATE`
//! at midnight (`date_trunc` of a `DATE`) is neither cast to `VARCHAR` nor an output column
//! (its text differs on HANA); and since text is ordered alike only against ASCII, `<`,
//! `<=`, `>`, `>=` and `BETWEEN` take two texts only when one is a string literal, `min` and
//! `max` take no text, and a text `ORDER BY` key is checked (`ast/exact/mod.rs` "Text order").

use super::{
    int_with_decimal, join_decimals, join_ints, longer, AliasRule, ArgKind, AvgRule, CaseMap,
    Checks, CommaJoin, DivByZero, Dollar, Edge, EngineSemantics, Escape, FloatToInt, FnId,
    FnResult, Fold, Frame, FunctionFact, Identifiers, IntDivision, LikeRules, Literals, Match,
    NullOrder, Numeric, Overflow, ParamSyntax, QueryRules, Question, RegexCi, RegexFlavor,
    Rounding, SignedZero, Temporal, TextCast, TextEquality, TextOrder, TextSemantics, TextToInt,
    TextUnit, Wording, Zone,
};
use crate::engine::types::{hana_column_type, NType};
use crate::engine::Engine;

/// SAP HANA. Each fact, and what justifies it (probe ids are in
/// `fixtures/duckdb_to_hana/probes.jsonl`, run on HANA Express by db-exec; `mod.rs` is
/// `ast/exact/mod.rs`, whose sections are named in quotes):
///
/// - `column_type`: `types::hana_column_type` (`CHAR`, `NCHAR` padded texts; `ALPHANUM`,
///   `SHORTTEXT`, LOBs opaque; `label.rs`); `types`: the names it knows (`INT`, `INTEGER` as
///   polyglot's HANA reader spells it in a `CAST`: `param-int-edges`).
/// - `coerce`: integers to the wider (`TINYINT` with `TINYINT` stays `TINYINT`: the module
///   documentation, `tinyint-compare-literals`, `tinyint-compare-columns`); an integer of at most
///   32 bits and a `DOUBLE` to `DOUBLE` (`where-double-vs-int-literal`, `param-int-double`,
///   `smalldecimal-compare`); `REAL` with `REAL` (`real-compare-columns`); an integer and a
///   decimal to a decimal (`where-int-vs-negative-decimal`). Unverified, so `None`: a `BIGINT`
///   with a `DOUBLE` (only 32-bit integers are probed), `REAL` with anything but `REAL`
///   (`real-vs-literal` declines), a decimal with a float (`where-double-vs-decimal-literal-eq`
///   declines), text with a date or time (chronologically on HANA;
///   `date-vs-str-literal`, `timestamp-vs-str-literal` decline), `CHAR` and `NCHAR` (padding),
///   a `DATE` with a `TIMESTAMP` (`date-eq-timestamp`, `seconddate-vs-timestamp` decline).
/// - `literals`: ASCII strings only (HANA reads a quoted literal as `VARCHAR`: `expr.rs`
///   `E::Literal`, `nonascii-literal`), `INTEGER` integers (`bigint-literal`), decimals of 18
///   digits, `DATE` literals (`date-literal`); `TIMESTAMP` literals unverified
///   (`timestamp-literal-typed` declines).
/// - `identifiers`: unquoted names folded to upper case, quoted ones matched exactly
///   (`mod.rs` "Names": every name is written quoted, in HANA's spelling; `identifier-case`).
/// - `text.order` by UTF-16 code unit (CESU-8: U+E000 to U+FFFF after the characters past
///   U+FFFF; `order-text`, `order-text-non-bmp`, `text-rank-order`, `text-max-window`);
///   `text.equality` binary (`str-eq-is-case-sensitive`, `str-eq-trailing-space`,
///   `text-group-by-non-bmp`, `text-distinct-non-bmp`, `text-partition-non-bmp`); `text.unit`
///   and `_` a UTF-16 code unit, maybe (`expr.rs` `like`; `length-substring-non-bmp`,
///   `like-underscore-non-bmp` decline, so the unit differs from DuckDB's either way); `\` as
///   a default `LIKE` escape unverified (`like-backslash`); case mapping unverified beyond
///   ASCII (`mod.rs` "Case mapping": `lower` maps U+0131 and U+017F to `i` and `s` in a
///   `WHERE`, db-exec run 50822841778, `lower-dotted-i`, `lower-kelvin`); text parameters at
///   most 5000 UTF-16 code units, an `NVARCHAR(5000)` (`mod.rs` "Parameters";
///   `param-text-5000-*`, `param-text-5001-*`); `LOWER` of printable ASCII maps `A`–`Z` to
///   `a`–`z` and leaves the rest (`ascii_case`: `lower-ascii`, `lower-ascii-where`); `||` of
///   at most 5000 characters, its longest `NVARCHAR` (`concat_units`; `mod.rs` "concat":
///   `concat-text-and-integers`, `concat-nested`, `concat-all-null-columns`; past it
///   unverified, `concat-over-5000`); no collation named.
/// - `nulls`: first ascending, last descending (`mod.rs` "Order"; `order-nulls-asc`,
///   `order-nulls-desc`); `NULLS FIRST` and `NULLS LAST` read (pair duckdb>hana writes one on
///   every order item: `order-nulls-asc`, `order-nulls-desc`).
/// - `numeric`: `/` of integers unverified (never sent: both sides are cast to `DOUBLE`,
///   `int-division`); -0.0 normalised to 0.0 (`mod.rs` "Allow-list"; `signed-zero-negate`,
///   `signed-zero-multiply`, `signed-zero-divide`: observed in runs their notes name); integer
///   overflow unverified (`mod.rs` "Errors": "may widen"; `smallint-arithmetic` stays in
///   range); no narrow integer arithmetic known to fail (`narrow_arith_fails_bits` 0: the
///   `tinyint-*` arithmetic probes return values on HANA); a float cast to an integer unverified (polyglot's normalization says it
///   truncates; `cast-double-to-integer` declines); `sum` of integers a `BIGINT`, of a
///   `BIGINT` too, failing beyond it
///   (`expr.rs` `E::Sum`); `avg` of integers unverified (written as a `DOUBLE` quotient,
///   `avg-int`); `CAST(DECIMAL AS DOUBLE)` not correctly rounded (`mod.rs` "Errors",
///   `decimal-as-double`, `decimal-min-max`); `/` by zero unverified
///   (`int-division-by-zero` declines on every pair with HANA, for the zero's sign); `CAST` of
///   text to an integer reads canonical
///   integer text as that integer, other text unverified (`text_to_int`; `mod.rs` "Text to
///   integer": `text-int-cast-canonical`, `text-bigint-cast-canonical`,
///   `text-smallint-cast-canonical`, `text-int-cast-case`, `text-int-cast-join`); `DOUBLE`
///   IEEE 754 (`ieee_double`; `mod.rs` "Division": `int-divide-by-column`,
///   `decimal-times-int-divide`, `decimal-output-round`).
/// - `temporal`: `current_date` in the server's time zone (`current-date`; polyglot's
///   `normalization/duckdb_to_hana.rs`); `date_trunc` of a `DATE` written as a `DATE`
///   (`ADD_DAYS(d, 1 - DAYOFYEAR(d))`; `date-trunc-where`).
/// - `regex`: PCRE (`LIKE_REGEXPR`): `.` maybe a UTF-16 unit (`regexp-dot` declines), `$` also
///   before a final newline (`regexp-dollar` declines), backtracking (`regexp-group-quantifiers`,
///   `regexp-two-unbounded` decline); `FLAG 'i'` folds as RE2 does (`regexp-kelvin-i`,
///   `regexp-long-s-i`, `regexp-class-kelvin-long-s-i`, `regexp-dotted-i`,
///   `regexp-dotless-i-lower`, `regexp-dotless-i-upper`, `regexp-dotless-i-word`,
///   `regexp-sharp-s-i` agree); `\z` matches at the end of the text (`end_of_text`: the
///   canonical-text checks of `text-int-cast-canonical`, `text-order-ascii`, `lower-ascii`
///   hold).
/// - `queries`: no order kept from a `WITH` query or derived table (`mod.rs` "Inner order");
///   a bare `ORDER BY` name reads the alias first, also inside an expression, and is an error
///   where two output columns have it (HANA as the source, probes run 51173941426:
///   `alias-order-by-shadows-column`, `alias-order-by-parenthesised`, `alias-distinct-order-by`
///   order by the alias `-i` as DuckDB does; `alias-order-by-expression-shadow` ordered by the
///   alias inside `i + 0`, not the column; `alias-order-by-star` failed with [268] column
///   ambiguously defined); no alias in `GROUP BY` (`mod.rs` "Select-list aliases";
///   `alias-group-by-alias` failed with [260] invalid column name); `HAVING` unverified
///   (`alias-having-alias`, `alias-having-shadows-column` decline); a parameter is never a position; the default
///   frame as DuckDB's (`mod.rs` "Windows"; `window-count-running-ties`,
///   `window-count-default-frame-explicit`); no `MIN` or `MAX` of a `BOOLEAN`
///   (`boolean-min-max`: `[266] inconsistent datatype`); a `FULL JOIN` on any condition
///   (`full-join-non-equi`, `full-join-subquery-in-on` run on HANA); how a comma list mixed
///   with `JOIN` groups is not probed (`comma_join`: HANA is no source; the translation writes
///   a chain of joins, which HANA reads left to right).
/// - `checks`: `CAST('x…' AS INTEGER)` fails, `[339] invalid number` (`invalid_number_fails`:
///   `text-int-cast-space`, `text-int-cast-plus`, `text-int-cast-leading-zero`,
///   `text-int-cast-decimal`, `text-int-cast-minus-zero`, `text-int-cast-exponent`,
///   `int-divide-by-negative-column`, `signed-zero-integer-divide`, `lower`, `order-text`).
/// - `params`: `?` in order of appearance (`ast/params/place.rs` writes each as a typed
///   `?`); no `$n` or named parameters; a text parameter `CAST(? AS NVARCHAR(5000))`.
/// - `functions`: the HANA spellings polyglot's `normalization/duckdb_to_hana.rs` writes
///   (`TRIM`, `YEAR`, `MONTH`, `DAYOFMONTH`, `DAYS_BETWEEN`, `LIKE_REGEXPR` (a predicate: `Edge::Predicate`), the aggregates,
///   the ranking functions, `COALESCE`), `UPPER` and `LOWER` (unverified beyond ASCII).
/// - `wording`: `DOUBLE`; `TINYINT`, unsigned, the integer a source sees wider (the decline
///   texts of `fixtures/duckdb_to_hana/snapshot.txt`).
pub(crate) static HANA: EngineSemantics = EngineSemantics {
    engine: Engine::Hana,
    display: "HANA",
    column_type: hana_column_type,
    types: &[
        "TINYINT",
        "SMALLINT",
        "INTEGER",
        "INT",
        "BIGINT",
        "DECIMAL",
        "SMALLDECIMAL",
        "DOUBLE",
        "REAL",
        "VARCHAR",
        "NVARCHAR",
        "CHAR",
        "NCHAR",
        "DATE",
        "TIME",
        "SECONDDATE",
        "TIMESTAMP",
        "BOOLEAN",
    ],
    coerce,
    literals: Literals {
        string_ascii_only: true,
        max_int_bits: 32,
        max_decimal_digits: 18,
        date: true,
        timestamp: false,
    },
    identifiers: Identifiers {
        unquoted: Fold::Upper,
        quoted: Match::Exact,
    },
    text: TextSemantics {
        order: TextOrder::Utf16CodeUnit,
        equality: TextEquality::Binary,
        unit: TextUnit::Utf16CodeUnit,
        like: LikeRules {
            underscore: TextUnit::Utf16CodeUnit,
            default_escape: Escape::Unverified,
        },
        case_map: CaseMap::Unverified,
        collations: &[],
        max_param_units: Some(5000),
        ascii_case: true,
        concat_units: Some(5000),
        // HANA writes its own `NVARCHAR(n)`, read by `engine_cast_type`; a common `VARCHAR`
        // is not probed.
        cast: TextCast::Unverified,
        empty_is_null: false,
    },
    nulls: NullOrder {
        asc_first: true,
        desc_first: false,
        nulls_clause: true,
    },
    numeric: Numeric {
        int_div: IntDivision::Unverified,
        signed_zero: SignedZero::Normalized,
        overflow: Overflow::Unverified,
        narrow_arith_fails_bits: 0,
        float_to_int: FloatToInt::Unverified,
        sum_int: NType::Int {
            bits: 64,
            signed: true,
        },
        sum_bigint: NType::Int {
            bits: 64,
            signed: true,
        },
        avg_int: AvgRule::Unverified,
        decimal_to_float: Rounding::NotCorrect,
        div_by_zero: DivByZero::Unverified,
        text_to_int: TextToInt::Canonical,
        ieee_double: true,
    },
    temporal: Temporal {
        current_zone: Zone::Server,
        date_trunc: NType::Date,
    },
    regex: RegexFlavor {
        name: "PCRE",
        unit: TextUnit::Utf16CodeUnit,
        dollar: Dollar::BeforeFinalNewline,
        backtracks: true,
        ci_extra_folds: &[('k', '\u{212A}'), ('s', '\u{017F}')],
        ci: RegexCi::Verified,
        end_of_text: Some("\\z"),
    },
    queries: QueryRules {
        keeps_inner_order: false,
        order_by_alias: AliasRule::AliasFirst,
        order_by_alias_in_expression: AliasRule::AliasFirst,
        order_by_ambiguous_fails: true,
        group_by_alias: AliasRule::NotAllowed,
        having_alias: AliasRule::Unverified,
        bare_param_key_is_position: false,
        default_frame: Frame::RangeToCurrentRow,
        min_max_bool: false,
        full_join_any_condition: true,
        comma_join: CommaJoin::Unverified,
        grouped_count_distinct: true,
    },
    params: ParamSyntax {
        dollar: false,
        question: Question::Positional,
        named: false,
        text_cast: NType::Text {
            max_units: Some(5000),
            fixed: false,
        },
    },
    functions: &FUNCTIONS,
    checks: Checks {
        invalid_number_fails: true,
    },
    wording: Wording {
        float64: "DOUBLE",
        narrow_int: Some("TINYINT (unsigned on HANA; cast it to INTEGER)"),
    },
};

const BIGINT: FnResult = FnResult::Type(NType::Int {
    bits: 64,
    signed: true,
});

const INTEGER: FnResult = FnResult::Type(NType::Int {
    bits: 32,
    signed: true,
});

const NVARCHAR: FnResult = FnResult::Type(NType::Text {
    max_units: None,
    fixed: false,
});

/// HANA's functions, as polyglot's `normalization/duckdb_to_hana.rs` writes DuckDB's (`YEAR`,
/// `MONTH`, `DAYOFMONTH` and `DAYS_BETWEEN` give an `INTEGER`, which the caller casts to
/// DuckDB's `BIGINT`: `mod.rs` "Output columns").
static FUNCTIONS: [FunctionFact; 19] = [
    FunctionFact {
        id: FnId::Count,
        names: &["COUNT"],
        args: &[ArgKind::Any],
        result: BIGINT,
        edges: &[],
    },
    // Written `COUNT(DISTINCT x)` (`count-distinct`).
    FunctionFact {
        id: FnId::CountDistinct,
        names: &[],
        args: &[ArgKind::Any],
        result: BIGINT,
        edges: &[],
    },
    // A `BIGINT`, failing beyond it (`expr.rs` `E::Sum`; `sum-int-type`, `sum-bigint`).
    FunctionFact {
        id: FnId::Sum,
        names: &["SUM"],
        args: &[ArgKind::Integer],
        result: BIGINT,
        edges: &[],
    },
    // Of integers unverified: written as a DOUBLE quotient (`expr.rs` `E::Avg`).
    FunctionFact {
        id: FnId::Avg,
        names: &["AVG"],
        args: &[ArgKind::Integer],
        result: FnResult::Type(NType::Decimal {
            precision: None,
            scale: None,
        }),
        edges: &[Edge::Unverified],
    },
    // No BOOLEAN (`boolean-min-max`).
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
    // `trim`, `varchar-trim-like`, `param-text-trim`.
    FunctionFact {
        id: FnId::Trim,
        names: &["TRIM"],
        args: &[ArgKind::Text],
        result: NVARCHAR,
        edges: &[Edge::SpacesOnly, Edge::NullPropagates],
    },
    // Beyond ASCII unverified (`mod.rs` "Case mapping"; `upper-*`).
    FunctionFact {
        id: FnId::Upper,
        names: &["UPPER"],
        args: &[ArgKind::Text],
        result: NVARCHAR,
        edges: &[Edge::Unverified],
    },
    // `lower-dotted-i`, `lower-kelvin` (db-exec run 50822841778): not DuckDB's mapping.
    FunctionFact {
        id: FnId::Lower,
        names: &["LOWER"],
        args: &[ArgKind::Text],
        result: NVARCHAR,
        edges: &[Edge::Unverified],
    },
    // `year`, `seconddate-cast-date`.
    FunctionFact {
        id: FnId::Year,
        names: &["YEAR"],
        args: &[ArgKind::Date],
        result: INTEGER,
        edges: &[Edge::NullPropagates],
    },
    FunctionFact {
        id: FnId::Month,
        names: &["MONTH"],
        args: &[ArgKind::Date],
        result: INTEGER,
        edges: &[Edge::NullPropagates],
    },
    FunctionFact {
        id: FnId::Day,
        names: &["DAYOFMONTH"],
        args: &[ArgKind::Date],
        result: INTEGER,
        edges: &[Edge::NullPropagates],
    },
    // No function of its own: `ADD_DAYS(d, 1 - DAYOFYEAR(d))`, `ADD_DAYS(d, 1 -
    // DAYOFMONTH(d))`, `d`, a DATE (`date-trunc-where`).
    FunctionFact {
        id: FnId::DateTrunc,
        names: &[],
        args: &[ArgKind::Unit, ArgKind::Date],
        result: FnResult::Type(NType::Date),
        edges: &[Edge::Units(&["year", "month", "day"]), Edge::NullPropagates],
    },
    // `DAYS_BETWEEN(a, b)`; months and years from `YEAR` and `MONTH`, counting boundaries
    // as DuckDB does (`date-diff-day`, `timestamp-cast-date-diff`).
    FunctionFact {
        id: FnId::DateDiff,
        names: &["DAYS_BETWEEN"],
        args: &[ArgKind::Unit, ArgKind::Date, ArgKind::Date],
        result: INTEGER,
        edges: &[
            Edge::Units(&["day", "month", "year"]),
            Edge::CountsBoundaries,
            Edge::NullPropagates,
        ],
    },
    // `s LIKE_REGEXPR pattern [FLAG 'i']`, a predicate (`regexp-*`).
    FunctionFact {
        id: FnId::RegexpMatch,
        names: &["LIKE_REGEXPR"],
        args: &[ArgKind::Text, ArgKind::Pattern, ArgKind::Options],
        result: FnResult::Type(NType::Bool),
        edges: &[Edge::NullPropagates, Edge::Predicate],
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

/// The type HANA compares an `a` with a `b` in (see [`HANA`]).
fn coerce(a: &NType, b: &NType) -> Option<NType> {
    use NType::*;
    Some(match (a, b) {
        (Int { bits, signed }, Int { bits: c, signed: t }) => join_ints((*bits, *signed), (*c, *t)),
        (Int { bits, .. }, Float { bits: 64 }) | (Float { bits: 64 }, Int { bits, .. })
            if *bits <= 32 =>
        {
            Float { bits: 64 }
        }
        (Float { bits: 32 }, Float { bits: 32 }) => Float { bits: 32 },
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
        (Timestamp { frac_digits: x }, Timestamp { frac_digits: y }) => Timestamp {
            frac_digits: *x.max(y),
        },
        _ => return None,
    })
}
