//! Engine-neutral value types ([`NType`]) and the views a source engine has of another
//! engine's columns ([`View`], [`views`]).

/// A value type, independent of any engine's spelling of it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NType {
    /// A boolean.
    Bool,
    /// An integer of `bits` bits (8, 16, 32, 64 or 128), signed or not.
    Int {
        /// The width: 8, 16, 32, 64 or 128.
        bits: u8,
        /// Whether negative values exist.
        signed: bool,
    },
    /// An exact decimal; `None` parts are unknown (a literal).
    Decimal {
        /// The number of digits, if known.
        precision: Option<u8>,
        /// The number of digits after the point, if known.
        scale: Option<u8>,
    },
    /// A binary floating-point number of `bits` bits (32 or 64).
    Float {
        /// The width: 32 or 64.
        bits: u8,
    },
    /// A text.
    Text {
        /// The longest value, in the engine's length units; `None`: unbounded or unknown.
        max_units: Option<u32>,
        /// Whether the type pads to its length (`CHAR`, `NCHAR`).
        fixed: bool,
    },
    /// A calendar date.
    Date,
    /// A time of day.
    Time,
    /// A date and time with `frac_digits` fractional second digits (HANA `SECONDDATE` 0, HANA
    /// `TIMESTAMP` 7, DuckDB and PostgreSQL 6).
    Timestamp {
        /// The number of fractional second digits.
        frac_digits: u8,
    },
    /// Any other type, by its name: never compared, grouped or computed.
    Opaque(String),
}

/// How a source engine sees the columns of a target engine's catalog: the source type of a
/// column of each target type. A remote scan may convert types (trex's HANA scan reads a HANA
/// `DECIMAL` as a DuckDB `DOUBLE`), and the source's query computes on what it sees.
#[derive(Debug, Clone, Copy)]
pub struct View {
    /// The view's name, for messages.
    pub name: &'static str,
    /// The source type of a target column of type `target`.
    pub source_type: fn(target: &NType) -> NType,
    /// Whether a text the view gives for a non-text target value (a temporal as ISO text)
    /// orders as the value does.
    pub text_orders_as_value: bool,
}

/// The views the translator knows.
pub mod views {
    use super::{NType, View};

    /// Each column as the target types it: the source engine reads the target's values
    /// unconverted.
    pub const NATIVE: View = View {
        name: "native",
        source_type: native,
        text_orders_as_value: false,
    };

    /// HANA columns as trex's HANA scan gives them to DuckDB: `TINYINT` and `SMALLINT` as
    /// `SMALLINT`, `REAL` as `FLOAT`, `DECIMAL` as `DOUBLE`, `DATE`, `TIME`, `SECONDDATE` and
    /// `TIMESTAMP` as ISO text (which orders as the values do); every other type as it is.
    pub const TREX_HANA_SCAN: View = View {
        name: "trex-hana-scan",
        source_type: trex_hana_scan,
        text_orders_as_value: true,
    };

    fn native(target: &NType) -> NType {
        target.clone()
    }

    fn trex_hana_scan(target: &NType) -> NType {
        match target {
            NType::Int {
                bits: 8,
                signed: false,
            }
            | NType::Int { bits: 16, .. } => NType::Int {
                bits: 16,
                signed: true,
            },
            NType::Float { bits: 32 } => NType::Float { bits: 32 },
            NType::Decimal { .. } => NType::Float { bits: 64 },
            NType::Date | NType::Time | NType::Timestamp { .. } => NType::Text {
                max_units: None,
                fixed: false,
            },
            other => other.clone(),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn trex_hana_scan_maps_as_the_scan_does() {
            let scan = TREX_HANA_SCAN.source_type;
            let text = NType::Text {
                max_units: None,
                fixed: false,
            };
            let small = NType::Int {
                bits: 16,
                signed: true,
            };
            assert_eq!(
                scan(&NType::Int {
                    bits: 8,
                    signed: false
                }),
                small
            );
            assert_eq!(scan(&small), small);
            assert_eq!(
                scan(&NType::Decimal {
                    precision: Some(10),
                    scale: Some(2)
                }),
                NType::Float { bits: 64 }
            );
            assert_eq!(scan(&NType::Date), text);
            assert_eq!(scan(&NType::Timestamp { frac_digits: 7 }), text);
            let int = NType::Int {
                bits: 32,
                signed: true,
            };
            assert_eq!(scan(&int), int);
            assert_eq!((NATIVE.source_type)(&NType::Date), NType::Date);
        }
    }
}
