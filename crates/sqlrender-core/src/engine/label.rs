//! The DuckDB → HANA translator's former operand classes, derived from [`Operand`]s: kept only
//! so that decline messages, which print a class (`DuckDB IN of Text and DateText`), keep their
//! exact text. No rule reads a class.

#![allow(dead_code)] // read by the derived pair rules' messages

use super::types::{NType, Operand, Typed};

/// How an integer computes on the two engines (see [`class`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Width {
    /// A HANA `TINYINT` seen as a DuckDB `SMALLINT`.
    Tiny,
    /// At most 32 bits on both engines, the source's range within the target's.
    Narrow,
    /// Any other integer.
    Wide,
}

/// An operand's class, spelled (`Debug`) as the translator's messages spell it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    /// An integer.
    Int(Width),
    /// A decimal on both engines (a literal).
    Decimal,
    /// A 64-bit float on the source.
    Double,
    /// A 32-bit float on the source.
    Real,
    /// A text on both engines.
    Text,
    /// A date on both engines.
    Date,
    /// A source timestamp that is a target date (a midnight).
    Midnight,
    /// A target `DATE` the source sees as text.
    DateText,
    /// A target `TIME` the source sees as text.
    TimeText,
    /// A target `SECONDDATE` (a timestamp without fractional digits) the source sees as text.
    SecondDateText,
    /// A target `TIMESTAMP` with seven fractional digits the source sees as text.
    TimestampText,
    /// A boolean on both engines.
    Boolean,
    /// A condition.
    Predicate,
    /// `NULL`.
    Null,
    /// Any other pair of types, an opaque or a fixed-length (padded) text among them.
    Unknown,
}

/// The class of `op`.
pub(crate) fn class(op: &Operand) -> Class {
    match op {
        Operand::Predicate => Class::Predicate,
        Operand::Null => Class::Null,
        Operand::Typed(t) => typed(t),
    }
}

fn typed(t: &Typed) -> Class {
    use NType::*;
    let (src, dst) = (&t.src, &t.dst);
    let opaque = |n: &NType| matches!(n, Opaque(_) | Text { fixed: true, .. });
    if opaque(src) || opaque(dst) {
        return Class::Unknown;
    }
    match (src, dst) {
        (
            Int {
                bits: 16,
                signed: true,
            },
            Int {
                bits: 8,
                signed: false,
            },
        ) => Class::Int(Width::Tiny),
        (Int { bits: a, .. }, Int { bits: b, .. }) => {
            if *a <= 32 && *b <= 32 && src.range_within(dst) {
                Class::Int(Width::Narrow)
            } else {
                Class::Int(Width::Wide)
            }
        }
        (Decimal { .. }, Decimal { .. }) => Class::Decimal,
        (Float { bits: 64 }, _) => Class::Double,
        (Float { bits: 32 }, _) => Class::Real,
        (Text { .. }, Text { .. }) => Class::Text,
        (Date, Date) => Class::Date,
        (Timestamp { .. }, Date) => Class::Midnight,
        (Text { .. }, Date) => Class::DateText,
        (Text { .. }, Time) => Class::TimeText,
        (Text { .. }, Timestamp { frac_digits: 0 }) => Class::SecondDateText,
        (Text { .. }, Timestamp { frac_digits: 7 }) => Class::TimestampText,
        (Bool, Bool) => Class::Boolean,
        _ => Class::Unknown,
    }
}

#[cfg(all(
    test,
    feature = "exact",
    feature = "engine-duckdb",
    feature = "engine-hana"
))]
mod tests {
    use super::*;
    use crate::engine::types::{hana_column_type, views};

    #[test]
    fn hana_columns_keep_their_classes() {
        // What the legacy `class_of` gave (`ast::exact::types`, removed in Task 5.5): the class
        // and whether the column is written `CAST(… AS DOUBLE)`.
        let names = [
            ("TINYINT", "Int(Tiny)", false),
            ("SMALLINT", "Int(Narrow)", false),
            ("INTEGER", "Int(Narrow)", false),
            ("BIGINT", "Int(Wide)", false),
            ("DECIMAL", "Double", true),
            ("SMALLDECIMAL", "Double", true),
            ("DOUBLE", "Double", false),
            ("REAL", "Real", false),
            ("VARCHAR", "Text", false),
            ("NVARCHAR", "Text", false),
            ("DATE", "DateText", false),
            ("TIME", "TimeText", false),
            ("SECONDDATE", "SecondDateText", false),
            ("TIMESTAMP", "TimestampText", false),
            ("BOOLEAN", "Boolean", false),
            ("CHAR", "Unknown", false),
            ("NCHAR", "Unknown", false),
            ("ALPHANUM", "Unknown", false),
            ("SHORTTEXT", "Unknown", false),
            ("CLOB", "Unknown", false),
            ("NCLOB", "Unknown", false),
            ("BLOB", "Unknown", false),
            ("VARBINARY", "Unknown", false),
            ("integer", "Int(Narrow)", false),
            (" nvarchar ", "Text", false),
            ("Decimal", "Double", true),
            ("timestamp", "TimestampText", false),
        ];
        for (name, theirs, theirs_cast) in names {
            let t = Typed::column(&views::TREX_HANA_SCAN, hana_column_type(name));
            let cast = t.cast_dst.is_some();
            let ours = class(&Operand::Typed(t));
            assert_eq!(format!("{ours:?}"), theirs, "{name}");
            assert_eq!(cast, theirs_cast, "{name}");
        }
        for name in ["CHAR", "NCHAR"] {
            let t = Typed::column(&views::TREX_HANA_SCAN, hana_column_type(name));
            assert_eq!(class(&Operand::Typed(t)), Class::Unknown, "{name}");
        }
        assert_eq!(class(&Operand::Null), Class::Null);
        assert_eq!(class(&Operand::Predicate), Class::Predicate);
        assert_eq!(format!("{:?}", class(&Operand::Null)), "Null");
    }

    #[test]
    fn derived_classes() {
        let both = |n: NType| {
            class(&Operand::Typed(Typed {
                src: n.clone(),
                dst: n,
                cast_dst: None,
            }))
        };
        let decimal = NType::Decimal {
            precision: None,
            scale: None,
        };
        assert_eq!(both(decimal), Class::Decimal);
        assert_eq!(both(NType::Date), Class::Date);
        assert_eq!(
            class(&Operand::Typed(Typed {
                src: NType::Timestamp { frac_digits: 6 },
                dst: NType::Date,
                cast_dst: None,
            })),
            Class::Midnight
        );
        assert_eq!(
            both(NType::Int {
                bits: 64,
                signed: true
            }),
            Class::Int(Width::Wide)
        );
        assert_eq!(format!("{:?}", Class::Int(Width::Tiny)), "Int(Tiny)");
    }
}
