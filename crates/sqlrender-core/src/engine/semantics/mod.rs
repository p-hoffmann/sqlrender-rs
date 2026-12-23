//! What each engine's SQL means, as data: one [`EngineSemantics`] per engine whose facts the
//! probes pin ([`DUCKDB`], [`HANA`], [`POSTGRESQL`], [`SQLSERVER`], [`ORACLE`]). A pair's `Exact`
//! rules are derived from the two entries;
//! a fact no probe confirms is `Unverified`, and a construct that depends on it declines.
//!
//! Each entry's documentation names, for every fact, the probes (in
//! `fixtures/duckdb_to_hana/probes.jsonl`) that justify it.

#![allow(dead_code)] // read by the derived pair rules

// One module per engine, built with the engine's feature.
#[cfg(feature = "engine-duckdb")]
mod duckdb;
#[cfg(feature = "engine-hana")]
mod hana;
#[cfg(feature = "engine-oracle")]
mod oracle;
#[cfg(feature = "engine-postgresql")]
mod postgresql;
#[cfg(feature = "engine-tsql")]
mod sqlserver;

#[cfg(feature = "engine-duckdb")]
pub(crate) use duckdb::DUCKDB;
#[cfg(feature = "engine-hana")]
pub(crate) use hana::HANA;
#[cfg(feature = "engine-oracle")]
pub(crate) use oracle::ORACLE;
#[cfg(feature = "engine-postgresql")]
pub(crate) use postgresql::POSTGRESQL;
#[cfg(feature = "engine-tsql")]
pub(crate) use sqlserver::SQLSERVER;

use super::types::NType;
use super::Engine;

/// Everything the translator knows about what one engine's SQL means.
#[derive(Debug)]
pub struct EngineSemantics {
    /// The engine.
    pub engine: Engine,
    /// Its name as people write it: `"DuckDB"`, `"HANA"`.
    pub display: &'static str,
    /// The [`NType`] of a column of the engine's catalog type `name`.
    pub column_type: fn(&str) -> NType,
    /// The engine's own type names, each a type [`EngineSemantics::column_type`] knows: the
    /// types a `CAST` on the engine can name.
    pub types: &'static [&'static str],
    /// The type a comparison (or a `CASE`, `coalesce` or `IN`) of an `a` and a `b` runs in on
    /// this engine: both are converted to it. `None` where the engine does not convert them
    /// implicitly, or where how it does is unverified.
    pub coerce: fn(&NType, &NType) -> Option<NType>,
    /// The literals the engine reads as the source engine means them.
    pub literals: Literals,
    /// How names are matched.
    pub identifiers: Identifiers,
    /// How text compares, orders and counts.
    pub text: TextSemantics,
    /// Where `NULL`s sort without `NULLS FIRST` or `NULLS LAST`.
    pub nulls: NullOrder,
    /// How numbers compute.
    pub numeric: Numeric,
    /// Dates and times.
    pub temporal: Temporal,
    /// The engine's regular expressions.
    pub regex: RegexFlavor,
    /// How queries read names, keep order and frame windows.
    pub queries: QueryRules,
    /// The parameters the engine's SQL has.
    pub params: ParamSyntax,
    /// The functions whose meaning is known, each [`FnId`] at most once.
    pub functions: &'static [FunctionFact],
    /// How a translation to the engine checks a value at run time.
    pub checks: Checks,
    /// How decline messages name the engine's types.
    pub wording: Wording,
}

/// How a translation to an engine checks a value at run time: where the engines agree on some
/// values only, the target computes the source's value where a check holds and fails
/// elsewhere, and a statement that fails on the target runs on the source (the `Exact` error
/// policy).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Checks {
    /// Whether `CAST` of a text that is no number (`'x…'`) to `INTEGER` fails at run time, for
    /// that row: the failure a check writes where it does not hold. The text is built from a
    /// value of the row, so that the engine cannot fold it to a constant and fail every
    /// statement.
    pub invalid_number_fails: bool,
}

/// How decline messages name an engine's types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wording {
    /// The engine's 64-bit float type: `"DOUBLE"`.
    pub float64: &'static str,
    /// The engine's integer type that holds fewer values than a source sees in it, and what to
    /// do about it (HANA: its unsigned `TINYINT`, a signed `SMALLINT` to DuckDB); `None`: none.
    pub narrow_int: Option<&'static str>,
}

/// The literals an engine reads as their text says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Literals {
    /// Whether only ASCII string literals are read as written.
    pub string_ascii_only: bool,
    /// The widest integer literal, in bits (signed).
    pub max_int_bits: u8,
    /// The most digits of a decimal literal.
    pub max_decimal_digits: u8,
    /// Whether `DATE 'yyyy-mm-dd'` is read as that date.
    pub date: bool,
    /// Whether `TIMESTAMP '…'` is read as that timestamp.
    pub timestamp: bool,
}

/// How an engine matches names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identifiers {
    /// An unquoted name.
    pub unquoted: Fold,
    /// A quoted name.
    pub quoted: Match,
}

/// How an unquoted name is matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fold {
    /// Folded to lower case, then matched exactly.
    Lower,
    /// Folded to upper case, then matched exactly.
    Upper,
    /// Matched ignoring case.
    Insensitive,
}

/// How a quoted name is matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Match {
    /// Exactly as written.
    Exact,
    /// Ignoring case.
    Insensitive,
}

/// How an engine's text compares, orders and counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextSemantics {
    /// How texts order (`ORDER BY`, `<`, `min`, `max`).
    pub order: TextOrder,
    /// When two texts are equal (`=`, `GROUP BY`, `DISTINCT`).
    pub equality: TextEquality,
    /// What one character is (`length`, `substring`, `.`).
    pub unit: TextUnit,
    /// `LIKE`.
    pub like: LikeRules,
    /// How `upper` and `lower` map.
    pub case_map: CaseMap,
    /// The collations a `COLLATE` names on the engine, each with how it orders texts (verified):
    /// a target orders as a source does through one of them (`Rewrite::Collate`).
    pub collations: &'static [(&'static str, TextOrder)],
    /// The longest text parameter the engine takes as written, in [`TextSemantics::unit`]s
    /// (`None`: no limit).
    pub max_param_units: Option<u32>,
    /// Whether `lower` and `upper` of printable ASCII (`' '` to `'~'`) map `A`–`Z` to `a`–`z`
    /// and back and leave every other character as it is.
    pub ascii_case: bool,
    /// The longest result of `||` whose value is verified, in [`TextSemantics::unit`]s
    /// (`None`: not verified).
    pub concat_units: Option<u32>,
    /// What a `CAST` to the common text types (`VARCHAR`, `VARCHAR(n)`, `TEXT`) gives on the
    /// engine as the source.
    pub cast: TextCast,
    /// Whether the empty text `''` is `NULL` (Oracle: a text that would be empty, a column
    /// value, a parameter or `''` itself, is `NULL`). Against an engine that keeps `''`, a
    /// text that is `''` on one engine is `NULL` on the other.
    pub empty_is_null: bool,
}

/// What a `CAST` to the common text types gives on an engine as the source: where it may cut
/// or convert the text, the translation, which writes unbounded text, declines it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextCast {
    /// The whole text, with or without a length (a length is ignored).
    Whole,
    /// The whole text without a length (`VARCHAR`, `TEXT`); `VARCHAR(n)` cuts it to `n`.
    WholeWithoutLength,
    /// Cut or converted either way (SQL Server: `VARCHAR` is `VARCHAR(30)`, in the code page).
    Bounded,
    /// Not verified.
    Unverified,
}

/// How texts order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextOrder {
    /// By Unicode code point (UTF-8 bytes).
    CodePoint,
    /// By UTF-16 code unit (CESU-8 bytes): U+E000 to U+FFFF after the characters past U+FFFF.
    Utf16CodeUnit,
    /// By a named collation.
    Collation(&'static str),
    /// Not verified.
    Unverified,
}

/// When two texts are equal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEquality {
    /// The same characters, case and trailing spaces included.
    Binary,
    /// Equal but for trailing spaces.
    PadSpace,
    /// Equal ignoring case.
    CaseInsensitive,
    /// Not verified.
    Unverified,
}

/// What one character of a text is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextUnit {
    /// A Unicode code point.
    CodePoint,
    /// A UTF-16 code unit (a character past U+FFFF is two).
    Utf16CodeUnit,
}

/// How `LIKE` reads its pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LikeRules {
    /// What `_` matches.
    pub underscore: TextUnit,
    /// The escape character without `ESCAPE`.
    pub default_escape: Escape,
}

/// The escape character of a `LIKE` pattern without `ESCAPE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Escape {
    /// None: `\` is a literal character.
    None,
    /// `\`.
    Backslash,
    /// Not verified.
    Unverified,
}

/// How `upper` and `lower` map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseMap {
    /// One code point at a time, Unicode's simple mapping (`upper('ß')` is `'ẞ'`).
    SimpleCodePoint,
    /// Not verified.
    Unverified,
}

/// Where `NULL`s sort without `NULLS FIRST` or `NULLS LAST`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NullOrder {
    /// Whether `NULL`s come first in an ascending order.
    pub asc_first: bool,
    /// Whether `NULL`s come first in a descending order.
    pub desc_first: bool,
    /// Whether the engine reads `NULLS FIRST` and `NULLS LAST` on an order item: as a target,
    /// where the engines' defaults differ, each item says where its `NULL`s go.
    pub nulls_clause: bool,
}

impl NullOrder {
    /// Whether `NULL`s come first, without `NULLS FIRST` or `NULLS LAST`, in a descending
    /// (`desc`) or ascending order.
    pub fn first(&self, desc: bool) -> bool {
        if desc {
            self.desc_first
        } else {
            self.asc_first
        }
    }

    /// Whether `self` and `other` sort `NULL`s alike without `NULLS FIRST` or `NULLS LAST`, in
    /// both directions.
    pub fn same_defaults(&self, other: &NullOrder) -> bool {
        self.asc_first == other.asc_first && self.desc_first == other.desc_first
    }
}

/// How an engine's numbers compute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Numeric {
    /// `/` of two integers.
    pub int_div: IntDivision,
    /// Whether a computation keeps -0.0.
    pub signed_zero: SignedZero,
    /// An integer result past its type (`+`, `-`, `*`, unary `-`, a narrowing `CAST`): where
    /// the source's is not an error and differs from the target's or is unverified, the walker
    /// declines those (`Pair::overflows_alike`).
    pub overflow: Overflow,
    /// The widest integers (in bits) whose `+`, `-`, `*` and unary `-` the engine computes in
    /// the operands' own type, raising an error where the result leaves it, on values that are
    /// ordinary for the type (`0 - 1` of an unsigned one); 0 where none is known to.
    pub narrow_arith_fails_bits: u8,
    /// Whether the engine's integers (a literal, an integer parameter, `count`) are of fixed
    /// widths that `+`, `-`, `*` and unary `-` can leave; false for Oracle, whose integers are
    /// `NUMBER`s of 38 digits.
    pub fixed_width_ints: bool,
    /// A float cast to an integer.
    pub float_to_int: FloatToInt,
    /// The type of `sum` of integers of at most 32 bits.
    pub sum_int: NType,
    /// The type of `sum` of wider integers (a `BIGINT`).
    pub sum_bigint: NType,
    /// How `avg` of integers is computed.
    pub avg_int: AvgRule,
    /// A decimal converted to a float.
    pub decimal_to_float: Rounding,
    /// `/` by zero.
    pub div_by_zero: DivByZero,
    /// `CAST` of text to an integer.
    pub text_to_int: TextToInt,
    /// Whether `DOUBLE` is IEEE 754 binary64: every integer within ±2^53 converts to it
    /// exactly, and `/` of two `DOUBLE`s is correctly rounded.
    pub ieee_double: bool,
}

/// How `CAST` of text to an integer reads the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextToInt {
    /// The canonical text of an integer within the type (an optional `-`, digits without a
    /// leading zero, or `0`) as that integer; what other text gives is not verified.
    Canonical,
    /// Canonical text as that integer, and other text too (spaces, `+`, leading zeros,
    /// decimals rounded, exponents, …).
    Lenient,
    /// Not verified.
    Unverified,
}

/// `/` of two integers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntDivision {
    /// A `DOUBLE` quotient.
    ToDouble,
    /// An integer quotient, truncated.
    Truncating,
    /// A decimal quotient.
    ToDecimal,
    /// Not verified: a translation casts both sides as the source divides.
    Unverified,
}

/// Whether a computation keeps -0.0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignedZero {
    /// `-0.0` is a value (`-x` of 0.0 is -0.0).
    Preserved,
    /// Every zero is 0.0.
    Normalized,
}

/// `/` by zero (of integers or floats).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DivByZero {
    /// `NULL`.
    Null,
    /// An error.
    Error,
    /// Not verified.
    Unverified,
}

/// An integer result past its type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overflow {
    /// An error.
    Error,
    /// A value of a wider type.
    Widens,
    /// Not verified.
    Unverified,
}

/// A float cast to an integer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatToInt {
    /// Rounded to the nearest integer.
    Rounds,
    /// Truncated toward zero.
    Truncates,
    /// Not verified.
    Unverified,
}

/// How `avg` of integers is computed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvgRule {
    /// The sum as a `DOUBLE` over the count as a `DOUBLE`, for integers of at most `max_bits`
    /// bits (wider ones are averaged otherwise).
    DoubleOfSumOverCount {
        /// The widest integer averaged so, in bits.
        max_bits: u8,
    },
    /// A decimal quotient.
    Decimal,
    /// Not verified.
    Unverified,
}

/// Whether a conversion is correctly rounded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rounding {
    /// Correctly rounded (the nearest value).
    Correct,
    /// Not always the nearest value.
    NotCorrect,
    /// Not verified.
    Unverified,
}

/// Dates and times.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Temporal {
    /// The time zone of `current_date`.
    pub current_zone: Zone,
    /// The type of `date_trunc` of a date (`DateTrunc`'s result).
    pub date_trunc: NType,
}

/// A time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    /// The session's.
    Session,
    /// The server's.
    Server,
}

/// An engine's regular expressions (its `RegexpMatch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegexFlavor {
    /// The library: `"RE2"`, `"PCRE"`.
    pub name: &'static str,
    /// What `.` and a bracket expression match one of.
    pub unit: TextUnit,
    /// Where `$` matches.
    pub dollar: Dollar,
    /// Whether matching backtracks (nested or adjacent unbounded repeats may take exponential
    /// time or hit a match limit).
    pub backtracks: bool,
    /// With case-insensitivity, the folds beyond ASCII of ASCII letters: (letter, character).
    pub ci_extra_folds: &'static [(char, char)],
    /// Whether case-insensitive matching is verified.
    pub ci: RegexCi,
    /// The escape that matches at the end of the text only (`\z`); `None`: none verified.
    pub end_of_text: Option<&'static str>,
}

/// Where `$` matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dollar {
    /// At the end only.
    EndOnly,
    /// At the end and before a final newline.
    BeforeFinalNewline,
}

/// Whether case-insensitive matching is verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegexCi {
    /// Verified, folds included.
    Verified,
    /// Not verified.
    Unverified,
}

/// How queries read names, keep order and frame windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueryRules {
    /// Whether a `WITH` query's or derived table's `ORDER BY` orders the rows of the query
    /// reading it (through projection and `WHERE`).
    pub keeps_inner_order: bool,
    /// An unqualified name in `ORDER BY` that is a select-list alias.
    pub order_by_alias: AliasRule,
    /// An unqualified name inside an `ORDER BY` expression (`i + 0`) that is a select-list
    /// alias and a column.
    pub order_by_alias_in_expression: AliasRule,
    /// Whether a bare `ORDER BY` name that two output columns have (a column of a `*` and an
    /// alias) is an error.
    pub order_by_ambiguous_fails: bool,
    /// An unqualified name in `GROUP BY` that is a select-list alias.
    pub group_by_alias: AliasRule,
    /// An unqualified name in `HAVING` that is a select-list alias.
    pub having_alias: AliasRule,
    /// Whether a bare parameter as a `GROUP BY` or `ORDER BY` item may be read as a position.
    pub bare_param_key_is_position: bool,
    /// A window's frame without a frame clause.
    pub default_frame: Frame,
    /// Whether `min` and `max` take a boolean.
    pub min_max_bool: bool,
    /// Whether a `FULL JOIN` runs whatever its `ON` condition; else only where the condition
    /// joins by merging or hashing: an `=` of a column of the joined table with one of the
    /// tables to its left among the top-level `AND` terms, or no column at all (a constant).
    pub full_join_any_condition: bool,
    /// How `FROM a, b JOIN c ON …` groups its tables.
    pub comma_join: CommaJoin,
}

/// How a `FROM` mixing a comma list and `JOIN` groups its tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommaJoin {
    /// A comma binds looser than `JOIN`: each comma item and the joins after it are one group,
    /// the groups crossed (`a, b JOIN c` is `a` crossed with `b JOIN c`).
    LooserThanJoin,
    /// Not verified.
    Unverified,
}

/// How a clause reads a name that is both a select-list alias and a column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AliasRule {
    /// The select item first.
    AliasFirst,
    /// The column first.
    ColumnFirst,
    /// No alias: the column only.
    NotAllowed,
    /// Not verified.
    Unverified,
}

/// A window's frame without a frame clause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frame {
    /// With an `ORDER BY`, `RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW` (the current
    /// row's peers included); without, the whole partition.
    RangeToCurrentRow,
    /// Not verified.
    Unverified,
}

/// The parameters an engine's SQL has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamSyntax {
    /// `$1`, `$2`, …
    pub dollar: bool,
    /// `?`.
    pub question: Question,
    /// Named parameters.
    pub named: bool,
    /// The type a text parameter is cast to when the engine is the target.
    pub text_cast: NType,
}

/// How `?` parameters are numbered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Question {
    /// In the order they appear in the statement.
    Positional,
    /// By their place in the text, which a parsed statement does not keep.
    ByTextPosition,
    /// No `?` parameters.
    None,
}

/// A function whose meaning on an engine is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionFact {
    /// Which function.
    pub id: FnId,
    /// The engine's names for it (empty: written otherwise, as the fact's documentation says).
    pub names: &'static [&'static str],
    /// Its arguments.
    pub args: &'static [ArgKind],
    /// Its result.
    pub result: FnResult,
    /// What it does at its edges.
    pub edges: &'static [Edge],
}

/// A function, independent of any engine's name for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FnId {
    /// `count(*)`, `count(x)`.
    Count,
    /// `count(DISTINCT x)`.
    CountDistinct,
    /// `sum(x)`.
    Sum,
    /// `avg(x)`.
    Avg,
    /// `min(x)`.
    Min,
    /// `max(x)`.
    Max,
    /// `trim(s)`.
    Trim,
    /// `upper(s)`.
    Upper,
    /// `lower(s)`.
    Lower,
    /// The year of a date.
    Year,
    /// The month of a date.
    Month,
    /// The day of the month of a date.
    Day,
    /// A date truncated to a unit.
    DateTrunc,
    /// The difference of two dates in a unit.
    DateDiff,
    /// Whether a regular expression matches anywhere in a text.
    RegexpMatch,
    /// `row_number()`.
    RowNumber,
    /// `rank()`.
    Rank,
    /// `dense_rank()`.
    DenseRank,
    /// `coalesce(…)`.
    Coalesce,
    /// `current_date`.
    CurrentDate,
    /// The length of a text.
    Length,
    /// Part of a text.
    Substring,
    /// A text with every occurrence of one text replaced by another.
    Replace,
    /// Texts joined.
    Concat,
    /// A number rounded to a number of decimal digits.
    Round,
}

/// What a function takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgKind {
    /// A value of any type the function's rules allow.
    Any,
    /// An integer.
    Integer,
    /// A text.
    Text,
    /// A date.
    Date,
    /// A unit, a string literal (`'day'`).
    Unit,
    /// A regular expression, a string literal.
    Pattern,
    /// Matching options, a string literal (`'i'`); may be left out.
    Options,
}

/// The result of a function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FnResult {
    /// Of this type.
    Type(NType),
    /// Of the type of its arguments (`min`, `max`, `coalesce`).
    Argument,
}

/// What a function does at its edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    /// A `NULL` argument gives `NULL`.
    NullPropagates,
    /// Removes spaces only (not tabs or newlines).
    SpacesOnly,
    /// The units whose meaning is known (lower case).
    Units(&'static [&'static str]),
    /// Counts unit boundaries crossed (`date_diff('month', '2020-01-31', '2020-02-01')` is 1).
    CountsBoundaries,
    /// Takes no boolean.
    NoBoolean,
    /// Skips a `NULL` argument (`NULL` only where every argument is).
    NullSkipped,
    /// What it does is not verified.
    Unverified,
    /// Written as a predicate, `s NAME pattern [FLAG f]`, not as a call (the regular
    /// expression match).
    Predicate,
}

/// The integer type a comparison of integers `a` and `b` runs in: the wider one when both are
/// signed or both unsigned; a signed and an unsigned integer in the signed one when it is
/// wider, else in a signed integer twice as wide as the unsigned one (at most 128 bits).
fn join_ints(a: (u8, bool), b: (u8, bool)) -> NType {
    let ((bits, signed), (other, other_signed)) = (a, b);
    if signed == other_signed {
        return NType::Int {
            bits: bits.max(other),
            signed,
        };
    }
    let (signed_bits, unsigned_bits) = if signed { (bits, other) } else { (other, bits) };
    let bits = if signed_bits > unsigned_bits {
        signed_bits
    } else {
        unsigned_bits.saturating_mul(2).min(128)
    };
    NType::Int { bits, signed: true }
}

/// The decimal digits of every value of an integer type (`INTEGER`: 10, `UBIGINT`: 20), as
/// both engines size the decimal an integer converts to.
fn int_digits(bits: u8, signed: bool) -> u8 {
    match (bits, signed) {
        (0..=8, _) => 3,
        (9..=16, _) => 5,
        (17..=32, _) => 10,
        (33..=64, true) => 19,
        (33..=64, false) => 20,
        _ => 39,
    }
}

/// The decimal a decimal of `precision`, `scale` and one of `other_precision`,
/// `other_scale` both convert to: as many digits before and after the point as either has
/// (`None` where either is unknown). `None` past 38 digits.
fn join_decimals(
    (p, s): (Option<u8>, Option<u8>),
    (q, t): (Option<u8>, Option<u8>),
) -> Option<NType> {
    let scale = match (s, t) {
        (Some(s), Some(t)) => Some(s.max(t)),
        _ => None,
    };
    let precision = match (p, s, q, t, scale) {
        (Some(p), Some(s), Some(q), Some(t), Some(scale)) => {
            let whole = p.saturating_sub(s).max(q.saturating_sub(t));
            let digits = whole.saturating_add(scale);
            if digits > 38 {
                return None;
            }
            Some(digits)
        }
        _ => None,
    };
    Some(NType::Decimal { precision, scale })
}

/// The decimal an integer of `bits` and a decimal of `precision`, `scale` both convert to.
fn int_with_decimal(
    bits: u8,
    signed: bool,
    precision: Option<u8>,
    scale: Option<u8>,
) -> Option<NType> {
    join_decimals(
        (Some(int_digits(bits, signed)), Some(0)),
        (precision, scale),
    )
}

/// The longer of two text bounds (`None`: unbounded).
fn longer(a: Option<u32>, b: Option<u32>) -> Option<u32> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// The entries of the engines built.
    static ENTRIES: &[&EngineSemantics] = &[
        #[cfg(feature = "engine-duckdb")]
        &DUCKDB,
        #[cfg(feature = "engine-hana")]
        &HANA,
        #[cfg(feature = "engine-postgresql")]
        &POSTGRESQL,
        #[cfg(feature = "engine-tsql")]
        &SQLSERVER,
        #[cfg(feature = "engine-oracle")]
        &ORACLE,
    ];

    #[test]
    fn entries_are_consistent() {
        for s in ENTRIES {
            let mut ids = HashSet::new();
            let mut names = HashSet::new();
            for f in s.functions {
                assert!(ids.insert(f.id), "{}: {:?} twice", s.display, f.id);
                for n in f.names {
                    assert!(
                        names.insert(n.to_ascii_lowercase()),
                        "{}: name {n} twice",
                        s.display
                    );
                }
            }
        }
        #[cfg(feature = "engine-hana")]
        {
            assert!(std::ptr::fn_addr_eq(
                HANA.column_type,
                crate::engine::types::hana_column_type as fn(&str) -> NType
            ));
            assert_eq!(HANA.engine, Engine::Hana);
        }
        #[cfg(feature = "engine-duckdb")]
        {
            assert_eq!(
                (DUCKDB.column_type)("UTINYINT"),
                NType::Int {
                    bits: 8,
                    signed: false
                }
            );
            assert_eq!(DUCKDB.engine, Engine::DuckDb);
        }
        for s in ENTRIES {
            // DuckDB's integer overflow is an error (the error policy rests on it); every other
            // engine's is unverified, so their integer arithmetic declines (`overflows_alike`).
            let overflow = if s.engine == Engine::DuckDb {
                Overflow::Error
            } else {
                Overflow::Unverified
            };
            assert_eq!(s.numeric.overflow, overflow, "{}", s.display);
            assert_eq!(
                s.numeric.float_to_int,
                FloatToInt::Unverified,
                "{}",
                s.display
            );
        }
        #[cfg(feature = "engine-postgresql")]
        assert_eq!(POSTGRESQL.engine, Engine::PostgreSql);
        #[cfg(feature = "engine-tsql")]
        assert_eq!(SQLSERVER.engine, Engine::SqlServer);
        #[cfg(feature = "engine-oracle")]
        assert_eq!(ORACLE.engine, Engine::Oracle);
        for s in ENTRIES {
            for name in s.types {
                assert!(
                    !matches!((s.column_type)(name), NType::Opaque(_)),
                    "{}: {name}",
                    s.display
                );
            }
        }
    }

    #[cfg(all(feature = "engine-duckdb", feature = "engine-hana"))]
    #[test]
    fn coercions() {
        let int = |bits, signed| NType::Int { bits, signed };
        let real = NType::Float { bits: 32 };
        let double = NType::Float { bits: 64 };
        let duck = DUCKDB.coerce;
        let hana = HANA.coerce;
        assert_eq!(duck(&int(8, false), &int(16, true)), Some(int(16, true)));
        assert_eq!(duck(&int(32, false), &int(32, true)), Some(int(64, true)));
        assert_eq!(hana(&int(8, false), &int(8, false)), Some(int(8, false)));
        assert_eq!(duck(&int(32, true), &double), Some(double.clone()));
        assert_eq!(duck(&real, &int(32, true)), None);
        assert_eq!(duck(&real, &real), Some(real.clone()));
        assert_eq!(duck(&real, &double), None);
        assert_eq!(hana(&int(8, false), &double), Some(double.clone()));
        assert_eq!(hana(&int(64, true), &double), None);
        let decimal = NType::Decimal {
            precision: Some(18),
            scale: Some(18),
        };
        assert_eq!(duck(&decimal, &double), None);
        assert_eq!(hana(&double, &decimal), None);
        for coerce in [duck, hana] {
            assert_eq!(
                coerce(&int(64, true), &decimal),
                Some(NType::Decimal {
                    precision: Some(37),
                    scale: Some(18)
                })
            );
        }
        assert_eq!(hana(&int(32, true), &double), Some(double));
        assert_eq!(hana(&real, &int(32, true)), None);
        let ts = NType::Timestamp { frac_digits: 6 };
        assert_eq!(duck(&NType::Date, &ts), Some(ts));
        assert_eq!(hana(&NType::Date, &NType::Date), Some(NType::Date));
        let text = NType::Text {
            max_units: None,
            fixed: false,
        };
        assert_eq!(duck(&text, &NType::Date), None);
        assert_eq!(hana(&text, &NType::Date), None);
        let opaque = NType::Opaque("CLOB".into());
        assert_eq!(duck(&opaque, &opaque), None);
        assert_eq!(hana(&opaque, &opaque), None);
        assert_eq!(
            duck(
                &int(32, true),
                &NType::Decimal {
                    precision: Some(4),
                    scale: Some(2)
                }
            ),
            Some(NType::Decimal {
                precision: Some(12),
                scale: Some(2)
            })
        );
    }

    #[cfg(feature = "engine-duckdb")]
    #[test]
    fn duckdb_column_types() {
        let t = DUCKDB.column_type;
        assert_eq!(
            t("decimal(10, 2)"),
            NType::Decimal {
                precision: Some(10),
                scale: Some(2)
            }
        );
        assert_eq!(
            t("DECIMAL"),
            NType::Decimal {
                precision: Some(18),
                scale: Some(3)
            }
        );
        assert_eq!(
            t("hugeint"),
            NType::Int {
                bits: 128,
                signed: true
            }
        );
        assert_eq!(t("FLOAT"), NType::Float { bits: 32 });
        assert_eq!(
            t("VARCHAR(10)"),
            NType::Text {
                max_units: None,
                fixed: false
            }
        );
        assert_eq!(t("TIMESTAMP"), NType::Timestamp { frac_digits: 6 });
        assert_eq!(t("TIMESTAMPTZ"), NType::Opaque("TIMESTAMPTZ".into()));
    }

    #[cfg(feature = "engine-postgresql")]
    #[test]
    fn postgresql_column_types() {
        let t = POSTGRESQL.column_type;
        let int = |bits| NType::Int { bits, signed: true };
        assert_eq!(t("integer"), int(32));
        assert_eq!(t("smallint"), int(16));
        assert_eq!(t("bigint"), int(64));
        assert_eq!(t("double precision"), NType::Float { bits: 64 });
        // REAL and TIME: no probe evidence on PostgreSQL (the table `types` is not seeded).
        assert_eq!(t("real"), NType::Opaque("REAL".into()));
        assert_eq!(t("time"), NType::Opaque("TIME".into()));
        assert!(!POSTGRESQL.types.contains(&"REAL") && !POSTGRESQL.types.contains(&"TIME"));
        assert_eq!(
            t("numeric"),
            NType::Decimal {
                precision: None,
                scale: None
            }
        );
        assert_eq!(
            t("NUMERIC(10, 2)"),
            NType::Decimal {
                precision: Some(10),
                scale: Some(2)
            }
        );
        let text = NType::Text {
            max_units: None,
            fixed: false,
        };
        assert_eq!(t("character varying"), text);
        assert_eq!(t("VARCHAR(20)"), text);
        assert_eq!(t("text"), text);
        assert_eq!(
            t("character"),
            NType::Text {
                max_units: Some(1),
                fixed: true
            }
        );
        assert_eq!(t("boolean"), NType::Bool);
        assert_eq!(t("date"), NType::Date);
        assert_eq!(
            t("time without time zone"),
            NType::Opaque("TIME WITHOUT TIME ZONE".into())
        );
        assert_eq!(
            t("timestamp without time zone"),
            NType::Timestamp { frac_digits: 6 }
        );
        assert_eq!(t("TIMESTAMP(3)"), NType::Timestamp { frac_digits: 3 });
        assert_eq!(
            t("timestamp with time zone"),
            NType::Opaque("TIMESTAMP WITH TIME ZONE".into())
        );
        let pg = POSTGRESQL.coerce;
        let ts = NType::Timestamp { frac_digits: 6 };
        assert_eq!(pg(&NType::Date, &ts), Some(ts));
        assert_eq!(
            pg(&int(32), &NType::Float { bits: 64 }),
            Some(NType::Float { bits: 64 })
        );
        assert_eq!(pg(&NType::Float { bits: 32 }, &int(32)), None);
        // `REAL` is in no table the probes seed on PostgreSQL: unverified.
        let real = NType::Float { bits: 32 };
        assert_eq!(pg(&real, &real), None);
        assert_eq!(
            pg(&NType::Float { bits: 64 }, &NType::Float { bits: 64 }),
            Some(NType::Float { bits: 64 })
        );
        assert_eq!(pg(&text, &NType::Date), None);
    }

    #[cfg(feature = "engine-tsql")]
    #[test]
    fn sqlserver_column_types() {
        let t = SQLSERVER.column_type;
        let int = |bits| NType::Int { bits, signed: true };
        assert_eq!(t("int"), int(32));
        assert_eq!(t("smallint"), int(16));
        assert_eq!(t("bigint"), int(64));
        assert_eq!(
            t("tinyint"),
            NType::Int {
                bits: 8,
                signed: false
            }
        );
        assert_eq!(t("float"), NType::Float { bits: 64 });
        // REAL (FLOAT(1) to FLOAT(24)), TIME and code-page VARCHAR: no probe evidence on SQL
        // Server (the table `types` is not seeded, the seed's text is NVARCHAR).
        assert_eq!(t("FLOAT(24)"), NType::Opaque("FLOAT(24)".into()));
        assert_eq!(t("real"), NType::Opaque("REAL".into()));
        assert_eq!(t("time(7)"), NType::Opaque("TIME(7)".into()));
        assert_eq!(t("varchar(20)"), NType::Opaque("VARCHAR(20)".into()));
        for name in ["REAL", "TIME", "VARCHAR"] {
            assert!(!SQLSERVER.types.contains(&name), "{name}");
        }
        assert_eq!(
            t("decimal(10,2)"),
            NType::Decimal {
                precision: Some(10),
                scale: Some(2)
            }
        );
        assert_eq!(
            t("DECIMAL"),
            NType::Decimal {
                precision: Some(18),
                scale: Some(0)
            }
        );
        let text = NType::Text {
            max_units: None,
            fixed: false,
        };
        assert_eq!(t("nvarchar(50)"), text);
        assert_eq!(t("nvarchar(max)"), text);
        assert_eq!(
            t("nchar(3)"),
            NType::Text {
                max_units: Some(3),
                fixed: true
            }
        );
        // No BOOLEAN: a BIT is a number from 0 to 1, never compared or computed.
        assert_eq!(t("BIT"), NType::Opaque("BIT".into()));
        assert_eq!(t("date"), NType::Date);
        assert_eq!(t("datetime2(6)"), NType::Timestamp { frac_digits: 6 });
        assert_eq!(t("datetime2"), NType::Timestamp { frac_digits: 7 });
        assert_eq!(t("datetime"), NType::Opaque("DATETIME".into()));
        let ms = SQLSERVER.coerce;
        let ts = NType::Timestamp { frac_digits: 6 };
        assert_eq!(ms(&NType::Date, &ts), Some(ts));
        assert_eq!(
            ms(&int(32), &NType::Float { bits: 64 }),
            Some(NType::Float { bits: 64 })
        );
        assert_eq!(ms(&int(64), &NType::Float { bits: 64 }), None);
        let real = NType::Float { bits: 32 };
        assert_eq!(ms(&real, &real), None);
        assert_eq!(ms(&text, &NType::Date), None);
        assert_eq!(SQLSERVER.text.equality, TextEquality::CaseInsensitive);
        assert_eq!(SQLSERVER.numeric.int_div, IntDivision::Truncating);
        assert!(SQLSERVER.nulls.asc_first && !SQLSERVER.nulls.desc_first);
        assert!(!SQLSERVER.nulls.nulls_clause);
    }

    #[cfg(feature = "engine-oracle")]
    #[test]
    fn oracle_column_types() {
        let t = ORACLE.column_type;
        let decimal = |p: Option<u8>, s: Option<u8>| NType::Decimal {
            precision: p,
            scale: s,
        };
        // Every number but a binary float is a NUMBER, a decimal.
        assert_eq!(t("NUMBER(9,0)"), decimal(Some(9), Some(0)));
        assert_eq!(t("number(10, 2)"), decimal(Some(10), Some(2)));
        assert_eq!(t("NUMBER(18)"), decimal(Some(18), Some(0)));
        assert_eq!(t("NUMBER(*,0)"), decimal(None, Some(0)));
        assert_eq!(t("NUMBER"), decimal(None, None));
        assert_eq!(t("INTEGER"), decimal(Some(38), Some(0)));
        assert_eq!(t("NUMBER(39,0)"), NType::Opaque("NUMBER(39,0)".into()));
        assert_eq!(t("NUMBER(2,-3)"), NType::Opaque("NUMBER(2,-3)".into()));
        assert_eq!(t("BINARY_DOUBLE"), NType::Float { bits: 64 });
        assert_eq!(t("BINARY_FLOAT"), NType::Float { bits: 32 });
        // FLOAT and DOUBLE PRECISION are decimal floats (FLOAT(126)); SMALLINT a NUMBER(38).
        for name in ["FLOAT", "FLOAT(53)", "DOUBLE PRECISION"] {
            assert_eq!(t(name), decimal(None, None), "{name}");
        }
        assert_eq!(t("SMALLINT"), decimal(Some(38), Some(0)));
        // REAL, TIME and VARCHAR(n): no probe evidence on Oracle (the table `types` is not
        // seeded).
        for name in ["REAL", "TIME", "VARCHAR(20)"] {
            assert_eq!(t(name), NType::Opaque(name.into()), "{name}");
        }
        let text = NType::Text {
            max_units: None,
            fixed: false,
        };
        assert_eq!(t("VARCHAR2(50)"), text);
        assert_eq!(t("varchar2(50 char)"), text);
        assert_eq!(t("NVARCHAR2(10)"), text);
        assert_eq!(
            t("CHAR(3 BYTE)"),
            NType::Text {
                max_units: Some(3),
                fixed: true
            }
        );
        // DATE holds a time of day.
        assert_eq!(t("DATE"), NType::Timestamp { frac_digits: 0 });
        assert_eq!(t("TIMESTAMP(6)"), NType::Timestamp { frac_digits: 6 });
        assert_eq!(t("TIMESTAMP"), NType::Timestamp { frac_digits: 6 });
        assert_eq!(
            t("TIMESTAMP(6) WITH TIME ZONE"),
            NType::Opaque("TIMESTAMP(6) WITH TIME ZONE".into())
        );
        assert_eq!(t("BOOLEAN"), NType::Opaque("BOOLEAN".into()));
        assert!(ORACLE.types.is_empty());
        let ora = ORACLE.coerce;
        let int = |bits| NType::Int { bits, signed: true };
        assert_eq!(ora(&int(32), &int(64)), Some(int(64)));
        assert_eq!(
            ora(&decimal(Some(9), Some(0)), &int(32)),
            Some(decimal(Some(10), Some(0)))
        );
        assert_eq!(
            ora(&decimal(Some(9), Some(0)), &NType::Float { bits: 64 }),
            None
        );
        let ts = NType::Timestamp { frac_digits: 6 };
        assert_eq!(ora(&NType::Timestamp { frac_digits: 0 }, &ts), Some(ts));
        assert_eq!(ora(&NType::Date, &NType::Date), None);
        assert_eq!(ORACLE.numeric.int_div, IntDivision::ToDecimal);
        assert!(!ORACLE.nulls.asc_first && ORACLE.nulls.desc_first);
        assert!(ORACLE.nulls.nulls_clause);
        assert_eq!(ORACLE.identifiers.unquoted, Fold::Upper);
        assert_eq!(ORACLE.identifiers.quoted, Match::Exact);
    }
}
