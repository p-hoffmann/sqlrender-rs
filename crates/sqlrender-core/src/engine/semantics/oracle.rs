//! [`ORACLE`]: what Oracle's SQL means.
//!
//! ## What Oracle does differently
//!
//! - The empty text `''` is `NULL`: a text that would be empty is `NULL`, `'' IS NULL` is
//!   true, and `length('')` is `NULL`.
//! - `DATE` holds a time of day (to the second): it is a timestamp, and `CAST(x AS DATE)`
//!   keeps the time.
//! - Every number but `BINARY_FLOAT` and `BINARY_DOUBLE` is a `NUMBER`, a decimal: `INTEGER`
//!   is `NUMBER(38)`, `/` of two integers a decimal quotient, `count` a `NUMBER`. `FLOAT` and
//!   `DOUBLE PRECISION` are decimals too (`FLOAT(126)`): a `CAST` to `DOUBLE` is no IEEE 754
//!   double.
//! - `VARCHAR2` holds at most 4000 bytes (`MAX_STRING_SIZE` `STANDARD`), and a `VARCHAR2`
//!   without a length is an error.
//! - `NULL`s sort last ascending, first descending; an order item takes `NULLS FIRST` and
//!   `NULLS LAST`.
//! - Unquoted names are folded to upper case.
//! - Parameters are `:name` or `:n` (a driver's `?` is bound so); regular expressions are POSIX
//!   EREs with Oracle's extensions (`REGEXP_LIKE`).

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

/// Oracle Database 23ai Free (`gvenzl/oracle-free:slim`), a database of character set
/// `AL32UTF8` and `MAX_STRING_SIZE` `STANDARD`, sessions as the driver opens them. Each fact
/// is unverified until the probes of the pairs duckdb>oracle and oracle>duckdb pin it (probe
/// ids are in `fixtures/probes/probes.jsonl`, run by `probes.yml` with `engines=oracle`; a
/// probe that fails on a fact changes the fact). Where a fact is not pinned, the value is the
/// one that declines more. What each fact rests on:
///
/// - `column_type`: Oracle's type names as the probe executor spells `ALL_TAB_COLUMNS`
///   (`NUMBER(9,0)`, `NUMBER`, `VARCHAR2(50)`, `BINARY_DOUBLE`, `DATE`, `TIMESTAMP(6)`, …) and
///   as a `CAST` writes them: `NUMBER(p,s)` a decimal (`NUMBER(p)` of scale 0, `NUMBER(*,s)`
///   of unknown precision, `NUMBER` of neither), `INTEGER`, `INT` and `SMALLINT` a
///   `NUMBER(38)` (Oracle's definition: a `CAST` to `SMALLINT` declines, `Pair::common_cast`);
///   `BINARY_DOUBLE` and `BINARY_FLOAT` floats; `FLOAT` and `DOUBLE PRECISION` unbounded
///   decimals (decimal floats); `VARCHAR2(n)`, `NVARCHAR2(n)` text, `CHAR(n)`, `NCHAR(n)`
///   padded text; `REAL`, `TIME` and `VARCHAR(n)` opaque (no probe reads one on Oracle: the
///   table `types` is not seeded there); `DATE` a timestamp of 0 fractional digits (`oracle_date_is_a_timestamp`);
///   `TIMESTAMP(p)` a timestamp (6 digits bare); `BOOLEAN` and every other type opaque.
///   `types`: none. polyglot's Oracle writer spells a `DOUBLE` (and a `BINARY_DOUBLE`) in a
///   `CAST` as `DOUBLE PRECISION`, a decimal, and an `INTEGER` as `NUMBER(38)`; a `VARCHAR2`
///   without a length is an error; a `DATE` is a timestamp. So no `CAST` to a common type is
///   written to Oracle.
/// - `coerce`: integers to the wider (an integer literal, `count`, a parameter: values the
///   source holds as integers, all `NUMBER`s on Oracle); an integer and a decimal, or two
///   decimals, to a decimal holding both; two `BINARY_DOUBLE`s, two `BINARY_FLOAT`s; two
///   timestamps (a `DATE` included) to the finer; unpadded texts (equality declines them all
///   the same). Unverified, so `None`: a `NUMBER` with a binary float, padded text, a date of
///   the source's (Oracle has none), anything else.
/// - `literals`: ASCII strings only, `INTEGER` integers, decimals of up to 38 digits; `DATE
///   '…'` and `TIMESTAMP '…'` unverified (a `DATE` literal is a midnight timestamp).
/// - `identifiers`: unquoted names folded to upper case, quoted names exact.
/// - `text`: order and equality unverified (no `NLS_SORT`, `NLS_COMP` or padding probe runs;
///   two `CHAR` literals compare blank-padded): every text comparison, group, order and `LIKE`
///   declines; a character a code point (`AL32UTF8`); `\` as a `LIKE` escape, case mapping,
///   `lower` of ASCII and `||` unverified; a text parameter at most 1000 characters (a
///   `VARCHAR2` bind of 4000 bytes, at most 4 bytes a character); a `CAST` to text as the
///   source unverified (`VARCHAR2(n)` counts bytes or characters, as `NLS_LENGTH_SEMANTICS`
///   says, and holds at most 4000 bytes); `''` read as `NULL` (`empty_is_null`: every text
///   value against an engine that keeps `''` declines).
/// - `nulls`: last ascending, first descending, with `NULLS FIRST` and `NULLS LAST`
///   (`order-nulls-asc`, `order-nulls-desc`): against DuckDB each order item says where its
///   `NULL`s go.
/// - `numeric`: `/` of integers a decimal quotient (`int-division`); -0.0 taken as normalised
///   to 0.0 (so every computation that may give it on DuckDB declines; `signed-zero-*`); `/`
///   by zero (`ORA-01476` for a `NUMBER`, not probed), integer overflow, a float cast to an
///   integer, `avg` of integers, a decimal cast to a float, `CAST` of text to an integer and
///   `BINARY_DOUBLE` as IEEE 754 unverified; no integer computed in its own type (every one
///   is a `NUMBER`, `fixed_width_ints` false: integer `+`, `-`, `*`, unary `-` and casts
///   between integers decline against an engine whose integers overflow); `sum` of integers
///   a `NUMBER`: `sum` has no function fact, so it declines. `INTEGER` and `SMALLINT` are
///   `NUMBER(38)`; `FLOAT`, `DOUBLE PRECISION` and `REAL` decimal floats (`Pair::common_cast`
///   declines a `CAST` to them).
/// - `temporal`: `current_date` in the session's time zone (no `CurrentDate` fact);
///   `TRUNC` of a `DATE` unverified (no `DateTrunc` fact).
/// - `regex`: POSIX EREs (`REGEXP_LIKE`), not among the flavours `engine::regex::portable`
///   knows: every regular expression declines.
/// - `queries`: no order kept from a derived table; an `ORDER BY`, `GROUP BY` or `HAVING`
///   name that is an alias unverified; a bare `ORDER BY` name two output columns have taken to
///   fail; a parameter never a position; the default frame unverified
///   (`window-count-running-ties`); no `MIN` or `MAX` of a boolean; a `FULL JOIN` on any
///   condition and how a comma list mixed with `JOIN` groups unverified.
/// - `params`: `?` in the order they appear (the probe executor binds each as `:k`); no `$n`,
///   no named parameter read as the source's; a text parameter a `VARCHAR2(1000 CHAR)`.
/// - `functions`: `COUNT` and `COUNT(DISTINCT …)` (a `NUMBER`), `MIN`, `MAX`, `COALESCE`,
///   `ROW_NUMBER`, `RANK`, `DENSE_RANK` (a `NUMBER`), `UPPER`, `LOWER` and `REGEXP_LIKE`
///   (unverified).
/// - `checks`: whether a cast of `'x…'` to an integer fails is not probed on Oracle, so no
///   check is written for it.
/// - `wording`: `BINARY_DOUBLE`; no integer holds fewer values than another engine sees in it.
pub(crate) static ORACLE: EngineSemantics = EngineSemantics {
    engine: Engine::Oracle,
    display: "Oracle",
    column_type,
    types: &[],
    coerce,
    literals: Literals {
        string_ascii_only: true,
        max_int_bits: 32,
        max_decimal_digits: 38,
        date: false,
        timestamp: false,
    },
    identifiers: Identifiers {
        unquoted: Fold::Upper,
        quoted: Match::Exact,
    },
    text: TextSemantics {
        order: TextOrder::Unverified,
        equality: TextEquality::Unverified,
        unit: TextUnit::CodePoint,
        like: LikeRules {
            underscore: TextUnit::CodePoint,
            default_escape: Escape::Unverified,
        },
        case_map: CaseMap::Unverified,
        collations: &[],
        max_param_units: Some(1000),
        ascii_case: false,
        concat_units: None,
        cast: TextCast::Unverified,
        empty_is_null: true,
    },
    nulls: NullOrder {
        asc_first: false,
        desc_first: true,
        nulls_clause: true,
    },
    numeric: Numeric {
        int_div: IntDivision::ToDecimal,
        signed_zero: SignedZero::Normalized,
        overflow: Overflow::Unverified,
        narrow_arith_fails_bits: 0,
        fixed_width_ints: false,
        float_to_int: FloatToInt::Unverified,
        sum_int: NUMBER_INTEGER,
        sum_bigint: NUMBER_INTEGER,
        avg_int: AvgRule::Unverified,
        decimal_to_float: Rounding::Unverified,
        div_by_zero: DivByZero::Unverified,
        text_to_int: TextToInt::Unverified,
        ieee_double: false,
    },
    temporal: Temporal {
        current_zone: Zone::Session,
        date_trunc: UNVERIFIED,
    },
    regex: RegexFlavor {
        name: "POSIX ERE",
        unit: TextUnit::CodePoint,
        dollar: Dollar::EndOnly,
        backtracks: true,
        ci_extra_folds: &[],
        ci: RegexCi::Unverified,
        end_of_text: None,
    },
    queries: QueryRules {
        keeps_inner_order: false,
        order_by_alias: AliasRule::Unverified,
        order_by_alias_in_expression: AliasRule::Unverified,
        order_by_ambiguous_fails: true,
        group_by_alias: AliasRule::Unverified,
        having_alias: AliasRule::Unverified,
        bare_param_key_is_position: false,
        default_frame: Frame::Unverified,
        min_max_bool: false,
        full_join_any_condition: false,
        comma_join: CommaJoin::Unverified,
    },
    params: ParamSyntax {
        dollar: false,
        question: Question::Positional,
        named: false,
        text_cast: NType::Text {
            max_units: Some(1000),
            fixed: false,
        },
    },
    functions: &FUNCTIONS,
    checks: Checks {
        invalid_number_fails: false,
    },
    wording: Wording {
        float64: "BINARY_DOUBLE",
        narrow_int: None,
    },
};

/// An integral `NUMBER` of unknown precision: `COUNT`, `ROW_NUMBER`, `SUM` of integers.
const NUMBER_INTEGER: NType = NType::Decimal {
    precision: None,
    scale: Some(0),
};

const NUMBER: FnResult = FnResult::Type(NUMBER_INTEGER);

const TEXT: FnResult = FnResult::Type(NType::Text {
    max_units: None,
    fixed: false,
});

/// A type no rule reads as known (`TRUNC` of a `DATE`, unverified): opaque.
const UNVERIFIED: NType = NType::Opaque(String::new());

/// Oracle's functions (`COUNT`, `ROW_NUMBER`, `RANK` and `DENSE_RANK` give a `NUMBER`). No
/// `SUM` or `AVG` (a `NUMBER`), `EXTRACT`, `TRIM`, `LENGTH`, `SUBSTR` or `REPLACE` (each
/// gives `NULL` for `''`), `TRUNC` of a date or `||` (which skips a `NULL`): each declines.
static FUNCTIONS: [FunctionFact; 11] = [
    // `count-star`, `count-column`: a `NUMBER`.
    FunctionFact {
        id: FnId::Count,
        names: &["COUNT"],
        args: &[ArgKind::Any],
        result: NUMBER,
        edges: &[],
    },
    // Written `COUNT(DISTINCT x)` (`count-distinct`).
    FunctionFact {
        id: FnId::CountDistinct,
        names: &[],
        args: &[ArgKind::Any],
        result: NUMBER,
        edges: &[],
    },
    // No boolean (`boolean-min-max`).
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
    // Unverified (`upper-*`).
    FunctionFact {
        id: FnId::Upper,
        names: &["UPPER"],
        args: &[ArgKind::Text],
        result: TEXT,
        edges: &[Edge::Unverified],
    },
    // Unverified (`lower-*`).
    FunctionFact {
        id: FnId::Lower,
        names: &["LOWER"],
        args: &[ArgKind::Text],
        result: TEXT,
        edges: &[Edge::Unverified],
    },
    // `REGEXP_LIKE(s, pattern[, flags])`, a condition: a POSIX ERE (`regexp-*`), unverified.
    FunctionFact {
        id: FnId::RegexpMatch,
        names: &["REGEXP_LIKE"],
        args: &[ArgKind::Text, ArgKind::Pattern, ArgKind::Options],
        result: FnResult::Type(NType::Bool),
        edges: &[Edge::NullPropagates, Edge::Unverified],
    },
    // `window-row-number*`.
    FunctionFact {
        id: FnId::RowNumber,
        names: &["ROW_NUMBER"],
        args: &[],
        result: NUMBER,
        edges: &[],
    },
    // `window-rank`.
    FunctionFact {
        id: FnId::Rank,
        names: &["RANK"],
        args: &[],
        result: NUMBER,
        edges: &[],
    },
    FunctionFact {
        id: FnId::DenseRank,
        names: &["DENSE_RANK"],
        args: &[],
        result: NUMBER,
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

/// The [`NType`] of an Oracle column of type `name`: a `CAST`'s spelling or the probe
/// executor's spelling of `ALL_TAB_COLUMNS` (case and surrounding spaces ignored; a text
/// length, in bytes or characters, too).
pub(crate) fn column_type(name: &str) -> NType {
    let name = name.trim().to_ascii_uppercase();
    let opaque = || NType::Opaque(name.clone());
    let (base, args) = match name.split_once('(') {
        Some((base, rest)) => match rest.trim().strip_suffix(')') {
            Some(args) => (base.trim(), Some(args.trim())),
            // `TIMESTAMP(6) WITH TIME ZONE`, `INTERVAL DAY(2) TO SECOND(6)`.
            None => return opaque(),
        },
        None => (name.as_str(), None),
    };
    let text = || NType::Text {
        max_units: None,
        fixed: false,
    };
    match (base, args) {
        ("NUMBER" | "DECIMAL" | "NUMERIC", None) => NType::Decimal {
            precision: None,
            scale: None,
        },
        ("NUMBER" | "DECIMAL" | "NUMERIC", Some(args)) => match number_args(args) {
            Some((precision, scale)) => NType::Decimal { precision, scale },
            None => opaque(),
        },
        ("INTEGER" | "INT" | "SMALLINT", None) => NType::Decimal {
            precision: Some(38),
            scale: Some(0),
        },
        // Decimal floats: `FLOAT(126)`, `FLOAT(n)` binary digits of a decimal. `REAL`
        // (`FLOAT(63)`) unverified: no probe reads one on Oracle.
        ("FLOAT" | "DOUBLE PRECISION", None) | ("FLOAT", Some(_)) => NType::Decimal {
            precision: None,
            scale: None,
        },
        ("BINARY_DOUBLE", None) => NType::Float { bits: 64 },
        ("BINARY_FLOAT", None) => NType::Float { bits: 32 },
        // `VARCHAR(n)` (a `VARCHAR2` of the session's length semantics) unverified: the seed's
        // text is `VARCHAR2(n CHAR)`.
        ("VARCHAR2" | "NVARCHAR2", Some(_)) => text(),
        ("CHAR" | "NCHAR", None) => NType::Text {
            max_units: Some(1),
            fixed: true,
        },
        ("CHAR" | "NCHAR", Some(n)) => match length(n) {
            Some(n) => NType::Text {
                max_units: Some(n),
                fixed: true,
            },
            None => opaque(),
        },
        ("DATE", None) => NType::Timestamp { frac_digits: 0 },
        ("TIMESTAMP", None) => NType::Timestamp { frac_digits: 6 },
        ("TIMESTAMP", Some(p)) => match p.parse::<u8>() {
            Ok(p) if p <= 9 => NType::Timestamp { frac_digits: p },
            _ => opaque(),
        },
        _ => opaque(),
    }
}

/// `p`, `p, s` or `*, s` of `NUMBER(…)`: a precision of 1 to 38 (`*`: unknown) and a scale
/// from 0 to the precision (a negative scale, or one past the precision, is opaque).
fn number_args(args: &str) -> Option<(Option<u8>, Option<u8>)> {
    let mut parts = args.split(',').map(str::trim);
    let precision = match parts.next()? {
        "*" => None,
        p => Some(p.parse::<u8>().ok().filter(|p| (1..=38).contains(p))?),
    };
    let scale = match parts.next() {
        Some(s) => s.parse::<u8>().ok()?,
        None => 0,
    };
    if parts.next().is_some() || precision.is_some_and(|p| scale > p) {
        return None;
    }
    Some((precision, Some(scale)))
}

/// The length of `CHAR(n)`, `CHAR(n CHAR)` or `CHAR(n BYTE)`.
fn length(args: &str) -> Option<u32> {
    let n = args
        .strip_suffix("CHAR")
        .or_else(|| args.strip_suffix("BYTE"))
        .unwrap_or(args);
    n.trim().parse().ok()
}

/// The type Oracle compares an `a` with a `b` in (see [`ORACLE`]).
fn coerce(a: &NType, b: &NType) -> Option<NType> {
    use NType::*;
    Some(match (a, b) {
        (Int { bits, signed }, Int { bits: c, signed: t }) => join_ints((*bits, *signed), (*c, *t)),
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
        (Float { bits: 64 }, Float { bits: 64 }) => Float { bits: 64 },
        (Float { bits: 32 }, Float { bits: 32 }) => Float { bits: 32 },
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
        (Timestamp { frac_digits: x }, Timestamp { frac_digits: y }) => Timestamp {
            frac_digits: *x.max(y),
        },
        _ => return None,
    })
}
