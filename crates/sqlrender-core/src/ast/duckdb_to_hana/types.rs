use super::build::unparen;
use polyglot_sql::expressions::Literal;
use polyglot_sql::Expression;

/// The construct of an inequality between two texts (see [`sortable`]).
pub(super) const TEXT_ORDER: &str =
    "DuckDB <, <=, >, >= or BETWEEN of two texts (DuckDB orders UTF-8, \
     HANA UTF-16 code units)";

/// Whether DuckDB holds an integer in at most 32 bits (`SMALLINT`, `INTEGER`) or may hold it
/// wider (`BIGINT`, `HUGEINT`); and a HANA `TINYINT` column, a `SMALLINT` on DuckDB but unsigned
/// (0 to 255) on HANA.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Width {
    /// A HANA `TINYINT` column: compared, ordered, grouped and returned as it is, cast to a
    /// signed type (`CAST(t AS INTEGER)`), divided (`/` casts both sides to `DOUBLE`), but never
    /// computed with in its own type (`+`, `-`, `*`, unary `-`, `sum`, `avg`, or mixed with other
    /// integers in a `CASE` or `coalesce`): HANA may compute in `TINYINT`, which cannot leave 0
    /// to 255, where DuckDB computes in `SMALLINT`.
    Tiny,
    Narrow,
    Wide,
}

/// Whether integers of `w` compute alike on DuckDB and HANA (see [`Width::Tiny`]).
pub(super) fn computes(w: Width) -> bool {
    w != Width::Tiny
}

/// The construct of a computation on a HANA `TINYINT` column (see [`Width::Tiny`]).
pub(super) const NEGATIVE_ZERO: &str =
    "DuckDB unary - of a DOUBLE (DuckDB negates 0.0 to -0.0, HANA to 0.0)";

pub(super) const MULTIPLY: &str =
    "DuckDB * of a DOUBLE other than by a positive integer literal (a zero \
    product may be -0.0 on DuckDB, 0.0 on HANA)";

pub(super) const DIVIDE: &str =
    "DuckDB / other than of an integer by a positive integer literal (a zero \
    quotient may be -0.0 on DuckDB, 0.0 on HANA)";

pub(super) const TINYINT: &str =
    "DuckDB computation on a HANA TINYINT (unsigned on HANA; cast it to INTEGER)";

/// What an operand is, as DuckDB computes with it (see the module documentation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Class {
    Int(Width),
    /// A decimal literal (`DECIMAL` on DuckDB).
    Decimal,
    Double,
    /// `REAL` on HANA, `FLOAT` on DuckDB.
    Real,
    /// Text: HANA `VARCHAR` or `NVARCHAR`, DuckDB `VARCHAR`.
    Text,
    /// A DuckDB `DATE`.
    Date,
    /// A DuckDB `TIMESTAMP` at midnight (`date_trunc` of a `DATE`), a `DATE` on HANA: the same
    /// value, compared as one, but its text and its output type differ.
    Midnight,
    /// A HANA `DATE` column: ISO text on DuckDB.
    DateText,
    /// A HANA `TIME` column: ISO text on DuckDB.
    TimeText,
    /// A HANA `SECONDDATE` column: ISO text on DuckDB.
    SecondDateText,
    /// A HANA `TIMESTAMP` column: ISO text on DuckDB, with HANA's seven fractional digits
    /// less trailing zeros (and the point when none are left).
    TimestampText,
    Boolean,
    /// A predicate (a comparison, `IS NULL`, `AND`, …): a condition, never an operand.
    Predicate,
    /// `NULL`: compares with anything known.
    Null,
    /// A type without verified semantics (`CHAR`, `ALPHANUM`, LOBs, …).
    Unknown,
}

/// The class of a HANA column of `DATA_TYPE_NAME` `data_type`, and whether it is written as
/// `CAST(… AS DOUBLE)` (a `DECIMAL`, which DuckDB reads as `DOUBLE`).
pub(super) fn class_of(data_type: &str) -> (Class, bool) {
    let class = match data_type.trim().to_ascii_uppercase().as_str() {
        "TINYINT" => Class::Int(Width::Tiny),
        "SMALLINT" | "INTEGER" => Class::Int(Width::Narrow),
        "BIGINT" => Class::Int(Width::Wide),
        "DECIMAL" | "SMALLDECIMAL" => return (Class::Double, true),
        "DOUBLE" => Class::Double,
        "REAL" => Class::Real,
        "VARCHAR" | "NVARCHAR" => Class::Text,
        "DATE" => Class::DateText,
        "TIME" => Class::TimeText,
        "SECONDDATE" => Class::SecondDateText,
        "TIMESTAMP" => Class::TimestampText,
        "BOOLEAN" => Class::Boolean,
        _ => Class::Unknown,
    };
    (class, false)
}

pub(super) fn known(c: Class) -> bool {
    !matches!(c, Class::Unknown | Class::Predicate)
}

/// Whether DuckDB and HANA compare an `a` with a `b` alike.
pub(super) fn comparable(a: Class, b: Class) -> bool {
    use Class::{Decimal, Double, Int};
    match (a, b) {
        (Class::Null, c) | (c, Class::Null) => known(c),
        (Int(_), Int(_)) | (Int(_), Decimal) | (Decimal, Int(_)) | (Decimal, Decimal) => true,
        (Double, Double) => true,
        (Double, Int(w)) | (Int(w), Double) => w <= Width::Narrow,
        // DuckDB compares a DATE with a TIMESTAMP as the TIMESTAMP of its midnight.
        (Class::Date | Class::Midnight, Class::Date | Class::Midnight) => true,
        _ => a == b && known(a),
    }
}

/// Whether values of class `c` that are equal are the same bits: not `DOUBLE` or `REAL`, where
/// -0.0 equals 0.0 (rows equal in such a key may still differ in output). HANA gives 0.0
/// where DuckDB gives -0.0, and the translation declines every DuckDB computation that can
/// make -0.0 of values without it (unary `-`, `*` and `/`: see "Allow-list"), so a group, a
/// `DISTINCT` row, `min` and `max` of a zero show 0.0 on both engines (the probes
/// `signed-zero-*`, `fixtures/duckdb_to_hana/probes.jsonl`).
pub(super) fn exact(c: Class) -> bool {
    !matches!(c, Class::Double | Class::Real)
}

/// Whether DuckDB and HANA group, sort and tell apart values of class `c` alike. Text only
/// groups and tells apart alike: see [`sortable`].
pub(super) fn orderable(c: Class) -> bool {
    c != Class::Null && comparable(c, c)
}

/// Whether DuckDB and HANA also order values of class `c` alike (`ORDER BY`, `min`, `max`): not
/// text. DuckDB orders `VARCHAR` by its UTF-8 bytes (code points); HANA orders by CESU-8 (UTF-16
/// code units), which puts the characters U+E000 to U+FFFF after those past U+FFFF (`'～'`
/// after `'😀'`). Two texts compare alike only when one is an ASCII literal ([`ascii_text`]).
pub(super) fn sortable(c: Class) -> bool {
    orderable(c) && c != Class::Text
}

/// Whether `min` and `max` of class `c` agree: [`sortable`], and not `BOOLEAN`, of which HANA
/// has no `MIN` or `MAX` (`[266] inconsistent datatype`).
pub(super) fn extremum(c: Class) -> bool {
    sortable(c) && c != Class::Boolean
}

/// Whether `e`, as written for HANA, is a string literal: ASCII (see "Allow-list"), so it
/// orders against any text alike on both engines (an ASCII character sorts before every other
/// character in UTF-8 and in UTF-16).
pub(super) fn ascii_text(e: &Expression) -> bool {
    matches!(unparen(e), Expression::Literal(l) if matches!(l.as_ref(), Literal::String(_)))
}

/// The construct of `upper` or `lower` other than as "Case mapping" allows.
pub(super) const CASE_MAPPING: &str =
    "DuckDB upper or lower other than upper of text compared by =, <> or \
     IN with ASCII constants without lower-case letters (DuckDB and HANA map case differently \
     beyond ASCII)";

/// The construct of a parameter as a bare `GROUP BY` or `ORDER BY` item.
pub(super) const PARAMETER_KEY: &str =
    "DuckDB parameter as a GROUP BY or ORDER BY item (DuckDB may read \
     it as a position)";

/// A `GROUP BY` item with a parameter in it (`x + $1`, or an alias naming such an item): each
/// `?` is its own expression to HANA, which may not match a select item to the group.
pub(super) const GROUP_BY_PARAMETER: &str = "DuckDB parameter in a GROUP BY item";

/// Whether DuckDB and HANA order an `a` of class `l` against a `b` of class `r` alike, the two
/// comparable: not two texts unless one is a string literal (see [`sortable`]).
pub(super) fn inequality_ok(a: &Expression, l: Class, b: &Expression, r: Class) -> bool {
    !(l == Class::Text && r == Class::Text) || ascii_text(a) || ascii_text(b)
}

/// The class of a `CASE` or `coalesce` whose results are of `classes`, if they agree.
pub(super) fn unify(classes: &[Class]) -> Option<Class> {
    let mut out = Class::Null;
    for &c in classes {
        out = match (out, c) {
            (o, Class::Null) => o,
            (Class::Null, c) if known(c) => c,
            (Class::Int(a), Class::Int(b)) if a == b || (computes(a) && computes(b)) => {
                Class::Int(a.max(b))
            }
            (o, c) if o == c => o,
            (Class::Date | Class::Midnight, Class::Date | Class::Midnight) => Class::Midnight,
            _ => return None,
        };
    }
    Some(out)
}

/// Whether DuckDB and HANA return a value of class `c` alike (after the caller's cast to
/// DuckDB's type of it).
pub(super) fn outputs(c: Class) -> bool {
    !matches!(c, Class::Predicate | Class::Decimal | Class::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes() {
        assert_eq!(class_of("NVARCHAR"), (Class::Text, false));
        assert_eq!(class_of("integer"), (Class::Int(Width::Narrow), false));
        assert_eq!(class_of("TINYINT"), (Class::Int(Width::Tiny), false));
        assert_eq!(class_of("SMALLINT"), (Class::Int(Width::Narrow), false));
        assert!(comparable(
            Class::Int(Width::Tiny),
            Class::Int(Width::Narrow)
        ));
        assert!(comparable(Class::Double, Class::Int(Width::Tiny)));
        assert_eq!(
            unify(&[Class::Int(Width::Tiny), Class::Int(Width::Narrow)]),
            None
        );
        assert_eq!(
            unify(&[
                Class::Int(Width::Tiny),
                Class::Null,
                Class::Int(Width::Tiny)
            ]),
            Some(Class::Int(Width::Tiny))
        );
        assert_eq!(class_of("BIGINT"), (Class::Int(Width::Wide), false));
        assert_eq!(class_of("DECIMAL"), (Class::Double, true));
        assert_eq!(class_of("REAL"), (Class::Real, false));
        assert_eq!(class_of("ALPHANUM").0, Class::Unknown);
        assert_eq!(class_of("CHAR").0, Class::Unknown);
        assert_eq!(class_of("DATE").0, Class::DateText);
        assert_eq!(class_of("TIME").0, Class::TimeText);
        assert!(comparable(Class::Int(Width::Wide), Class::Null));
        assert!(comparable(Class::Int(Width::Wide), Class::Decimal));
        assert!(comparable(Class::Double, Class::Int(Width::Narrow)));
        assert!(!comparable(Class::Double, Class::Int(Width::Wide)));
        assert!(!comparable(Class::Double, Class::Decimal));
        assert!(!comparable(Class::Real, Class::Double));
        assert!(comparable(Class::Real, Class::Real));
        assert!(!comparable(Class::Text, Class::Int(Width::Narrow)));
        assert!(!comparable(Class::DateText, Class::TimeText));
        assert!(!comparable(Class::DateText, Class::Date));
        assert!(!comparable(Class::DateText, Class::Text));
        assert!(!comparable(Class::Unknown, Class::Unknown));
        assert!(!comparable(Class::Predicate, Class::Predicate));
        assert!(!comparable(Class::Null, Class::Predicate));
        assert!(comparable(Class::Boolean, Class::Boolean));
        assert_eq!(
            unify(&[
                Class::Int(Width::Narrow),
                Class::Null,
                Class::Int(Width::Wide)
            ]),
            Some(Class::Int(Width::Wide))
        );
        assert_eq!(unify(&[Class::Int(Width::Narrow), Class::Decimal]), None);
        assert_eq!(unify(&[Class::Null]), Some(Class::Null));
        assert!(comparable(Class::Midnight, Class::Date));
        assert!(comparable(Class::Midnight, Class::Midnight));
        assert!(!comparable(Class::Midnight, Class::DateText));
        assert_eq!(unify(&[Class::Date, Class::Date]), Some(Class::Date));
        assert_eq!(
            unify(&[Class::Date, Class::Midnight]),
            Some(Class::Midnight)
        );
    }
}
