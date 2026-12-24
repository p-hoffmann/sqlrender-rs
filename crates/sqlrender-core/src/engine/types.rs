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
    /// An exact decimal; `None` parts are unknown.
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

impl NType {
    /// Whether every value of `self` is a value of `other`, unchanged: an integer that fits,
    /// a float into a float at least as wide, an integer into a float whose mantissa holds it
    /// (16 bits into 32, 32 bits into 64), a decimal into one with as many digits before and
    /// after the point, a text into one at least as long with the same padding, a date into a
    /// timestamp (its midnight), a timestamp into one with as many fractional digits. A type
    /// with an unknown bound (a `None` precision or length) is exactly into one only where no
    /// bound is needed. Never for [`NType::Opaque`]. The value only: a date as a timestamp is
    /// the same instant, but its output (type and text) differs. Text lengths are compared as
    /// given, whatever unit each engine counts in.
    pub fn exactly_into(&self, other: &NType) -> bool {
        use NType::*;
        match (self, other) {
            (Opaque(_), _) | (_, Opaque(_)) => false,
            (Bool, Bool) | (Date, Date) | (Time, Time) => true,
            (Int { .. }, Int { .. }) => self.range_within(other),
            (Int { bits, signed }, Float { bits: f }) => {
                magnitude_bits(*bits, *signed) <= mantissa_bits(*f)
            }
            (Int { bits, signed }, Decimal { precision, scale }) => {
                match (precision, scale.unwrap_or(0)) {
                    (Some(p), s) if s <= *p => int_digits(*bits, *signed) <= p - s,
                    _ => false,
                }
            }
            (
                Decimal {
                    precision: Some(p),
                    scale: Some(0),
                },
                Int { bits, signed: true },
            ) => *p <= full_digits(*bits),
            (
                Decimal {
                    precision: Some(p),
                    scale: Some(s),
                },
                Decimal {
                    precision: Some(q),
                    scale: Some(t),
                },
            ) => s <= t && p.saturating_sub(*s) <= q.saturating_sub(*t),
            (Float { bits: a }, Float { bits: b }) => a <= b,
            (
                Text {
                    max_units: a,
                    fixed: f,
                },
                Text {
                    max_units: b,
                    fixed: g,
                },
            ) => f == g && fits(*a, *b),
            (Date, Timestamp { .. }) => true,
            (Timestamp { frac_digits: a }, Timestamp { frac_digits: b }) => a <= b,
            _ => false,
        }
    }

    /// Whether every value of `self` lies within the range of `other` (between its least and
    /// its greatest value), though perhaps not exactly one of its values: an integer that
    /// fits, any integer of at most 127 magnitude bits into a 32-bit float and any into a
    /// 64-bit float, a decimal of known precision and scale whose digits before the point fit
    /// (a decimal without a scale floats: its exponent has no bound here), a text no longer
    /// than the other's longest, a date into a timestamp, a timestamp into a timestamp. A type
    /// with an unknown bound is within one only where no bound is needed. Never for
    /// [`NType::Opaque`].
    ///
    /// Type-level only: the value ranges of an engine's dates and timestamps (HANA's 0001 to
    /// 9999, DuckDB's wider) belong to its semantics, and text lengths are compared as given,
    /// whatever unit each engine counts in.
    pub fn range_within(&self, other: &NType) -> bool {
        use NType::*;
        match (self, other) {
            (Opaque(_), _) | (_, Opaque(_)) => false,
            (Bool, Bool) | (Date, Date) | (Time, Time) => true,
            (Int { bits: a, signed: s }, Int { bits: b, signed: t }) => match (*s, *t) {
                (true, false) => false,
                (false, true) => a < b,
                _ => a <= b,
            },
            (Int { bits, signed }, Float { bits: f }) => {
                *f >= 64 || (*f >= 32 && magnitude_bits(*bits, *signed) <= 127)
            }
            (Int { bits, signed }, Decimal { precision, scale }) => {
                match (precision, scale.unwrap_or(0)) {
                    (Some(p), s) if s <= *p => int_digits(*bits, *signed) <= p - s,
                    _ => false,
                }
            }
            (
                Decimal {
                    precision: Some(p),
                    scale: Some(s),
                },
                Int { bits, signed: true },
            ) => p.saturating_sub(*s) <= full_digits(*bits),
            (
                Decimal {
                    precision: Some(p),
                    scale: Some(s),
                },
                Decimal {
                    precision: Some(q),
                    scale: t,
                },
            ) => p.saturating_sub(*s) <= q.saturating_sub(t.unwrap_or(0)),
            (
                Decimal {
                    precision: Some(p),
                    scale: Some(s),
                },
                Float { bits },
            ) => *bits >= 32 && p.saturating_sub(*s) <= 38,
            (Float { bits: a }, Float { bits: b }) => a <= b,
            (Text { max_units: a, .. }, Text { max_units: b, .. }) => fits(*a, *b),
            (Date, Timestamp { .. }) | (Timestamp { .. }, Timestamp { .. }) => true,
            _ => false,
        }
    }
}

impl std::str::FromStr for NType {
    type Err = super::ParseNameError;

    /// The type named `s`, as [`NType`]'s `Display` writes it: `bool`, `int8` … `int128`,
    /// `uint8` … `uint128`, `decimal`, `decimal(p)` (scale 0), `decimal(p,s)`, `float32`,
    /// `float64`, `text`, `text(n)`, `char(n)`, `date`, `time`, `timestamp` (6 digits),
    /// `timestamp(n)` and `opaque(NAME)`. Names ignore case and surrounding whitespace; an
    /// opaque type's name is kept as written.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        use NType::*;
        let bad = || {
            super::ParseNameError::new(format!(
                "unknown type `{s}` (expected bool, int8..int128, uint8..uint128, \
                 decimal[(p[,s])], float32, float64, text[(n)], char(n), date, time, \
                 timestamp[(n)] or opaque(NAME))"
            ))
        };
        let t = s.trim();
        let (name, args) = match t.split_once('(') {
            Some((n, rest)) => (n.trim(), Some(rest.strip_suffix(')').ok_or_else(bad)?)),
            None => (t, None),
        };
        let name = name.to_ascii_lowercase();
        if name == "opaque" {
            return match args.map(str::trim) {
                Some(a) if !a.is_empty() => Ok(Opaque(a.to_string())),
                _ => Err(bad()),
            };
        }
        // The numbers in parentheses; none without them.
        let nums = match args {
            None => Vec::new(),
            Some(a) => a
                .split(',')
                .map(|n| n.trim().parse::<u32>().map_err(|_| bad()))
                .collect::<Result<Vec<u32>, _>>()?,
        };
        let byte = |n: u32| u8::try_from(n).map_err(|_| bad());
        Ok(match (name.as_str(), nums.as_slice()) {
            ("bool", []) => Bool,
            ("date", []) => Date,
            ("time", []) => Time,
            ("float32", []) => Float { bits: 32 },
            ("float64", []) => Float { bits: 64 },
            ("timestamp", []) => Timestamp { frac_digits: 6 },
            ("timestamp", [n]) => Timestamp {
                frac_digits: byte(*n)?,
            },
            ("decimal", []) => Decimal {
                precision: None,
                scale: None,
            },
            ("decimal", [p]) => Decimal {
                precision: Some(byte(*p)?),
                scale: Some(0),
            },
            ("decimal", [p, sc]) => Decimal {
                precision: Some(byte(*p)?),
                scale: Some(byte(*sc)?),
            },
            ("text", []) => Text {
                max_units: None,
                fixed: false,
            },
            ("text", [n]) => Text {
                max_units: Some(*n),
                fixed: false,
            },
            ("char", [n]) => Text {
                max_units: Some(*n),
                fixed: true,
            },
            (n, []) => {
                let (signed, bits) = match n.strip_prefix("uint") {
                    Some(b) => (false, b),
                    None => (true, n.strip_prefix("int").ok_or_else(bad)?),
                };
                match bits.parse::<u8>() {
                    Ok(bits @ (8 | 16 | 32 | 64 | 128)) => Int { bits, signed },
                    _ => return Err(bad()),
                }
            }
            _ => return Err(bad()),
        })
    }
}

impl std::fmt::Display for NType {
    /// The type's name, as [`NType`]'s `FromStr` reads it; a decimal with an unknown precision
    /// or scale is `decimal`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NType::Bool => f.write_str("bool"),
            NType::Int { bits, signed } => {
                write!(f, "{}int{bits}", if *signed { "" } else { "u" })
            }
            NType::Decimal {
                precision: Some(p),
                scale: Some(s),
            } => write!(f, "decimal({p},{s})"),
            NType::Decimal { .. } => f.write_str("decimal"),
            NType::Float { bits } => write!(f, "float{bits}"),
            NType::Text {
                max_units: Some(n),
                fixed: true,
            } => write!(f, "char({n})"),
            NType::Text {
                max_units: Some(n), ..
            } => write!(f, "text({n})"),
            NType::Text { .. } => f.write_str("text"),
            NType::Date => f.write_str("date"),
            NType::Time => f.write_str("time"),
            NType::Timestamp { frac_digits } => write!(f, "timestamp({frac_digits})"),
            NType::Opaque(name) => write!(f, "opaque({name})"),
        }
    }
}

/// The bits of an integer's greatest magnitude: `bits - 1` when signed.
fn magnitude_bits(bits: u8, signed: bool) -> u16 {
    u16::from(bits).saturating_sub(u16::from(signed))
}

/// The bits of a float's mantissa, counting the implicit one.
fn mantissa_bits(float_bits: u8) -> u16 {
    match float_bits {
        0..=32 => 24,
        _ => 53,
    }
}

/// The decimal digits of an integer type's widest value (`TINYINT`, 255: 3). No power of two
/// is a power of ten, so `2^m - 1` has the digits of `2^m`.
fn int_digits(bits: u8, signed: bool) -> u8 {
    (f64::from(magnitude_bits(bits, signed)) * std::f64::consts::LOG10_2).floor() as u8 + 1
}

/// The most decimal digits a signed integer of `bits` bits holds in every value (`SMALLINT`:
/// 4, as 99999 does not fit).
fn full_digits(bits: u8) -> u8 {
    (f64::from(magnitude_bits(bits, true)) * std::f64::consts::LOG10_2).floor() as u8
}

/// Whether a length bound `a` fits in `b` (`None`: unbounded).
fn fits(a: Option<u32>, b: Option<u32>) -> bool {
    match (a, b) {
        (_, None) => true,
        (Some(a), Some(b)) => a <= b,
        (None, Some(_)) => false,
    }
}

/// A value as two engines type it: `src`, the source engine's type (through the [`View`] for
/// a target column), and `dst`, the target engine's.
#[allow(dead_code)] // read by the derived pair rules
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Typed {
    /// The source engine's type.
    pub src: NType,
    /// The target engine's type.
    pub dst: NType,
    /// The type the target must cast the value to before computing or returning it, when the
    /// view converted it: a HANA `DECIMAL` that trex's scan reads as a `DOUBLE` is
    /// `Some(Float { bits: 64 })`.
    pub cast_dst: Option<NType>,
}

#[allow(dead_code)] // read by the derived pair rules
impl Typed {
    /// A target column of type `dst` as `view` gives it to the source engine. A decimal the
    /// view reads as a float is cast to that float on the target.
    pub(crate) fn column(view: &View, dst: NType) -> Typed {
        let src = (view.source_type)(&dst);
        let cast_dst = match (&src, &dst) {
            (NType::Float { .. }, NType::Decimal { .. }) => Some(src.clone()),
            _ => None,
        };
        Typed { src, dst, cast_dst }
    }
}

/// What a rule is asked about: a typed value, a predicate (a comparison, `IS NULL`, `AND`, …:
/// a condition, never a value), or `NULL` (no type of its own).
#[allow(dead_code)] // read by the derived pair rules
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Operand {
    /// A value of a type on each engine.
    Typed(Typed),
    /// A condition.
    Predicate,
    /// `NULL`.
    Null,
}

/// The [`NType`] of a HANA column of `DATA_TYPE_NAME` `name` (case and surrounding spaces
/// ignored): `CHAR` and `NCHAR` are fixed (padded) texts; `ALPHANUM`, `SHORTTEXT`, the LOBs,
/// `VARBINARY` and every other unlisted type are [`NType::Opaque`].
#[cfg(feature = "engine-hana")]
pub(crate) fn hana_column_type(name: &str) -> NType {
    let name = name.trim().to_ascii_uppercase();
    let text = |fixed| NType::Text {
        max_units: None,
        fixed,
    };
    match name.as_str() {
        "TINYINT" => NType::Int {
            bits: 8,
            signed: false,
        },
        "SMALLINT" => NType::Int {
            bits: 16,
            signed: true,
        },
        // `INT` as HANA's reader names `INTEGER` in a `CAST`.
        "INTEGER" | "INT" => NType::Int {
            bits: 32,
            signed: true,
        },
        "BIGINT" => NType::Int {
            bits: 64,
            signed: true,
        },
        // Both float (no fixed scale) without a declared precision: SMALLDECIMAL's exponent
        // reaches 368, DECIMAL's 6144.
        "DECIMAL" | "SMALLDECIMAL" => NType::Decimal {
            precision: None,
            scale: None,
        },
        "DOUBLE" => NType::Float { bits: 64 },
        "REAL" => NType::Float { bits: 32 },
        "VARCHAR" | "NVARCHAR" => text(false),
        "CHAR" | "NCHAR" => text(true),
        "DATE" => NType::Date,
        "TIME" => NType::Time,
        "SECONDDATE" => NType::Timestamp { frac_digits: 0 },
        "TIMESTAMP" => NType::Timestamp { frac_digits: 7 },
        "BOOLEAN" => NType::Bool,
        _ => NType::Opaque(name),
    }
}

/// A type polyglot keeps in an engine's own spelling, having no common type for it (a HANA
/// `INT`, `TINYINT` or `NVARCHAR(5000)` as HANA's reader gives them): its name and its
/// parameters (sizes). `None` for a common type (`DataType::Int`, `VarChar`, …).
#[cfg(feature = "exact")]
pub(crate) fn engine_type(t: &polyglot_sql::expressions::DataType) -> Option<(&str, &[u32])> {
    match t {
        polyglot_sql::expressions::DataType::Hana { hana_type } => {
            Some((hana_type.name.as_str(), hana_type.parameters.as_slice()))
        }
        _ => None,
    }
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
    /// Whether the caller casts each output column to the source's type of it with the source
    /// engine's own `CAST` (trex: `SELECT CAST("c1" AS <type>) …` over the scan).
    pub source_casts_output: bool,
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
        source_casts_output: false,
    };

    /// HANA columns as trex's HANA scan gives them to DuckDB: `TINYINT` and `SMALLINT` as
    /// `SMALLINT`, `REAL` as `FLOAT`, `DECIMAL` as `DOUBLE`, `DATE`, `TIME`, `SECONDDATE` and
    /// `TIMESTAMP` as ISO text (which orders as the values do); every other type as it is.
    /// trex casts each output column to DuckDB's type of it with DuckDB's `CAST`
    /// ([`crate::translate_duckdb_to_hana()`]).
    pub const TREX_HANA_SCAN: View = View {
        name: "trex-hana-scan",
        source_type: trex_hana_scan,
        text_orders_as_value: true,
        source_casts_output: true,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn int(bits: u8, signed: bool) -> NType {
        NType::Int { bits, signed }
    }

    fn decimal(p: u8, s: u8) -> NType {
        NType::Decimal {
            precision: Some(p),
            scale: Some(s),
        }
    }

    #[test]
    fn integers_fit_as_their_ranges_do() {
        assert!(int(8, false).range_within(&int(16, true)));
        assert!(!int(16, true).range_within(&int(8, false)));
        assert!(!int(8, true).range_within(&int(64, false)));
        assert!(!int(32, false).range_within(&int(32, true)));
        assert!(int(32, true).exactly_into(&int(64, true)));
        assert!(int(16, true).exactly_into(&NType::Float { bits: 32 }));
        assert!(!int(32, true).exactly_into(&NType::Float { bits: 32 }));
        assert!(int(32, true).exactly_into(&NType::Float { bits: 64 }));
        assert!(!int(64, true).exactly_into(&NType::Float { bits: 64 }));
        assert!(int(64, true).range_within(&NType::Float { bits: 64 }));
        assert!(int(128, true).range_within(&NType::Float { bits: 32 }));
        assert!(!int(128, false).range_within(&NType::Float { bits: 32 }));
        assert!(int(32, true).exactly_into(&decimal(10, 0)));
        assert!(!int(32, true).exactly_into(&decimal(10, 1)));
        assert!(int(64, false).exactly_into(&decimal(20, 0)));
        assert!(!int(64, false).exactly_into(&decimal(19, 0)));
        assert!(decimal(9, 0).exactly_into(&int(32, true)));
        assert!(!decimal(10, 0).exactly_into(&int(32, true)));
        assert!(!decimal(4, 1).exactly_into(&int(32, true)));
        assert!(decimal(4, 1).range_within(&int(16, true)));
        assert!(decimal(18, 2).exactly_into(&decimal(20, 4)));
        let floating = |precision| NType::Decimal {
            precision,
            scale: None,
        };
        #[cfg(feature = "engine-hana")]
        {
            assert_eq!(hana_column_type("SMALLDECIMAL"), floating(None));
            assert!(!hana_column_type("SMALLDECIMAL").range_within(&int(64, true)));
        }
        assert!(!floating(Some(16)).range_within(&int(64, true)));
        assert!(!floating(Some(16)).range_within(&decimal(38, 0)));
        assert!(!floating(None).range_within(&NType::Float { bits: 64 }));
        assert!(!floating(Some(16)).range_within(&NType::Float { bits: 64 }));
        assert!(decimal(38, 0).range_within(&NType::Float { bits: 64 }));
        assert!(!decimal(39, 0).range_within(&NType::Float { bits: 64 }));
        assert!(!decimal(18, 2).exactly_into(&decimal(18, 4)));
    }

    #[test]
    fn other_types() {
        let opaque = NType::Opaque("CLOB".into());
        assert!(!opaque.exactly_into(&opaque));
        assert!(!opaque.range_within(&opaque));
        let text = |max_units, fixed| NType::Text { max_units, fixed };
        assert!(text(Some(5), false).exactly_into(&text(None, false)));
        assert!(!text(None, false).exactly_into(&text(Some(5000), false)));
        assert!(!text(Some(5), true).exactly_into(&text(Some(5), false)));
        assert!(text(Some(5), true).range_within(&text(Some(5), false)));
        assert!(NType::Date.exactly_into(&NType::Timestamp { frac_digits: 0 }));
        assert!(!NType::Timestamp { frac_digits: 0 }.exactly_into(&NType::Date));
        let ts = |frac_digits| NType::Timestamp { frac_digits };
        assert!(ts(6).exactly_into(&ts(7)));
        assert!(!ts(7).exactly_into(&ts(6)));
        assert!(ts(7).range_within(&ts(6)));
        assert!(NType::Float { bits: 32 }.exactly_into(&NType::Float { bits: 64 }));
        assert!(!NType::Float { bits: 64 }.exactly_into(&NType::Float { bits: 32 }));
        assert!(!NType::Bool.exactly_into(&int(8, false)));
    }

    #[test]
    fn names_round_trip() {
        for name in [
            "bool",
            "int8",
            "int32",
            "uint16",
            "int128",
            "decimal",
            "decimal(10,2)",
            "float32",
            "float64",
            "text",
            "text(30)",
            "char(8)",
            "date",
            "time",
            "timestamp(6)",
            "opaque(OTHER)",
        ] {
            let t: NType = name.parse().unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(t.to_string(), name);
        }
        assert_eq!("INT32".parse::<NType>(), Ok(int(32, true)));
        assert_eq!(" decimal ( 10 , 2 ) ".parse::<NType>(), Ok(decimal(10, 2)));
        assert_eq!(
            "decimal(10)".parse::<NType>(),
            Ok(NType::Decimal {
                precision: Some(10),
                scale: Some(0)
            })
        );
        assert_eq!(
            "timestamp".parse::<NType>(),
            Ok(NType::Timestamp { frac_digits: 6 })
        );
        for bad in [
            "",
            "int7",
            "integer",
            "boolean",
            "decimal(1,2,3)",
            "decimal(300)",
            "decimal()",
            "char",
            "text(x)",
            "text(1",
            "opaque()",
            "bool(1)",
        ] {
            assert!(bad.parse::<NType>().is_err(), "{bad}");
        }
        assert_eq!(
            "int7".parse::<NType>().unwrap_err().to_string(),
            "unknown type `int7` (expected bool, int8..int128, uint8..uint128, decimal[(p[,s])], \
             float32, float64, text[(n)], char(n), date, time, timestamp[(n)] or opaque(NAME))"
        );
    }
}
