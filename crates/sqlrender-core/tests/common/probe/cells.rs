//! Values in one normal form, so that results of different engines compare.
//!
//! An executor turns each value it reads into a [`Cell`] in its natural form (an integer or a
//! decimal as [`Cell::Exact`] with the engine's digits, a float bit for bit as [`Cell::Approx`],
//! …). A comparison takes each column's [`Kind`] from the reference side ([`kinds`]) and puts the
//! cells of both sides into that kind ([`conform`]), bit for bit or to 13 significant digits.
//!
//! Under trex's topology (DuckDB reading HANA tables through the hana extension's scan), the
//! scan's view of a value is [`trex_value`]: dates and times as text
//! ([`normalize_hana_timestamp`]), decimals as `DOUBLE` ([`decimal_f64`]).
//!
//! A parameter's value never appears in a message of this module ([`withheld`]).

use super::Bound;

/// What a column holds, which the other side's values are put into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    /// Integers and decimals: compared as exact decimal numbers.
    Exact,
    /// `FLOAT`, `DOUBLE`: compared bit for bit, or to 13 significant digits.
    Approx,
    Text,
    Date,
    Timestamp,
    Other,
}

/// A value. `Other` keeps what has no normal form here, which then compares unequal.
///
/// - `Exact`: a decimal number's digits; as an executor reads it, the engine's spelling (`1.50`);
///   after [`conform`], [`exact`]'s.
/// - `Approx`: a float as Rust's shortest round-trip text (`{:?}`, `-0.0` kept); after
///   [`conform`] with `approximate`, [`approx`]'s.
/// - `Date`: `YYYY-MM-DD`. `Timestamp`: `YYYY-MM-DD hh:mm:ss.ffffff` (seven digits where the
///   seventh is not zero). A time of day is `Text` (`hh:mm:ss[.ffffff]`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cell {
    Null,
    Bool(bool),
    Exact(String),
    Approx(String),
    Text(String),
    Date(String),
    Timestamp(String),
    Other(String),
}

impl std::fmt::Display for Cell {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Cell::Null => write!(f, "NULL"),
            Cell::Bool(b) => write!(f, "{b}"),
            Cell::Exact(s) | Cell::Approx(s) | Cell::Date(s) | Cell::Timestamp(s) => {
                write!(f, "{s}")
            }
            Cell::Text(s) => write!(f, "{s:?}"),
            Cell::Other(s) => write!(f, "<{s}>"),
        }
    }
}

impl Cell {
    /// The cell's kind; `None` for `NULL`.
    pub fn kind(&self) -> Option<Kind> {
        Some(match self {
            Cell::Null => return None,
            Cell::Bool(_) => Kind::Bool,
            Cell::Exact(_) => Kind::Exact,
            Cell::Approx(_) => Kind::Approx,
            Cell::Text(_) => Kind::Text,
            Cell::Date(_) => Kind::Date,
            Cell::Timestamp(_) => Kind::Timestamp,
            Cell::Other(_) => Kind::Other,
        })
    }
}

/// A decimal number's digits in one form: no sign for zero, no leading zeros before the
/// point, no trailing zeros after it, no point without a fraction.
pub fn exact(s: &str) -> String {
    let (negative, digits) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let (int, frac) = digits.split_once('.').unwrap_or((digits, ""));
    let int = int.trim_start_matches('0');
    let frac = frac.trim_end_matches('0');
    let int = if int.is_empty() { "0" } else { int };
    let body = if frac.is_empty() {
        int.to_string()
    } else {
        format!("{int}.{frac}")
    };
    if negative && body != "0" {
        format!("-{body}")
    } else {
        body
    }
}

/// A float's normal form: bit for bit (Rust's shortest round-trip text, `-0.0` kept), or to 13
/// significant digits.
pub fn float(x: f64, approximate: bool) -> String {
    if approximate {
        approx(x)
    } else {
        format!("{x:?}")
    }
}

pub fn approx(x: f64) -> String {
    if x == 0.0 {
        // Also -0.0.
        "0".to_string()
    } else if x.is_finite() {
        format!("{x:.12e}")
    } else {
        format!("{x}")
    }
}

/// Days since 1970-01-01 to (year, month, day) (Howard Hinnant's algorithm).
pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

pub fn date(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Microseconds since 1970 as `YYYY-MM-DD hh:mm:ss.ffffff`.
pub fn timestamp(micros: i64) -> String {
    const DAY: i64 = 86_400_000_000;
    let rem = micros.rem_euclid(DAY);
    let secs = rem / 1_000_000;
    format!(
        "{} {:02}:{:02}:{:02}.{:06}",
        date(micros.div_euclid(DAY)),
        secs / 3600,
        secs % 3600 / 60,
        secs % 60,
        rem % 1_000_000
    )
}

/// Microseconds since midnight as `hh:mm:ss`, with `.ffffff` where there is a fraction.
pub fn time_of_day(micros: i64) -> String {
    let secs = micros.div_euclid(1_000_000);
    let frac = micros.rem_euclid(1_000_000);
    let hms = format!(
        "{:02}:{:02}:{:02}",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    );
    if frac == 0 {
        hms
    } else {
        format!("{hms}.{frac:06}")
    }
}

/// HANA's `YYYY-MM-DDThh:mm:ss[.fffffff]` as a [`timestamp`]: six fractional digits when the
/// seventh is zero (DuckDB has microseconds), else all seven (unequal on purpose).
pub fn hana_timestamp(s: &str) -> String {
    let s = s.replacen('T', " ", 1);
    match s.split_once('.') {
        None => format!("{s}.000000"),
        Some((head, frac)) if frac.len() == 7 && frac.ends_with('0') => {
            format!("{head}.{}", &frac[..6])
        }
        Some(_) => s,
    }
}

/// trex's `normalize_hana_timestamp`: `T` to a space, trailing fractional zeros and a bare `.`
/// dropped.
pub fn normalize_hana_timestamp(s: &str) -> String {
    let mut out = if s.len() > 10 && s.as_bytes()[10] == b'T' {
        let mut t = s.to_string();
        t.replace_range(10..11, " ");
        t
    } else {
        s.to_string()
    };
    if let Some(dot) = out.find('.') {
        let trimmed_len = out[dot + 1..].trim_end_matches('0').len();
        out.truncate(dot + 1 + trimmed_len);
        if out.ends_with('.') {
            out.truncate(dot);
        }
    }
    out
}

/// A decimal's `DOUBLE` as trex's scan makes it: hdbconnect hands a HANA `DECIMAL` over as a
/// `BigDecimal`, and `try_into::<f64>()` is `BigDecimal::to_f64`. `None` for text that is not a
/// decimal.
pub fn decimal_f64(text: &str) -> Option<f64> {
    use bigdecimal::ToPrimitive as _;
    let d: bigdecimal::BigDecimal = text.parse().ok()?;
    d.to_f64()
}

/// The text of a date, time or timestamp cell.
fn temporal_text(cell: &Cell) -> Option<&str> {
    match cell {
        Cell::Date(s) | Cell::Timestamp(s) | Cell::Text(s) => Some(s),
        _ => None,
    }
}

/// A value of a column of type `column_type` (a HANA type as hdbconnect's `TypeId` names it, or
/// a DuckDB type as `DESCRIBE` does) as trex's hana scan delivers it (`map_hana_type`, then
/// `write_column`): a date, time or timestamp as [`normalize_hana_timestamp`] text, a decimal as
/// a `DOUBLE` ([`decimal_f64`]); anything else unchanged.
pub fn trex_value(cell: &Cell, column_type: &str) -> Cell {
    const TEMPORAL: [&str; 8] = [
        "DAYDATE",
        "SECONDTIME",
        "LONGDATE",
        "SECONDDATE",
        "DATE",
        "TIME",
        "TIMESTAMP",
        "TIMESTAMP_S",
    ];
    const DECIMAL: [&str; 3] = ["FIXED8", "FIXED12", "FIXED16"];
    match cell {
        Cell::Null => Cell::Null,
        _ if TEMPORAL.contains(&column_type) => match temporal_text(cell) {
            Some(s) => Cell::Text(normalize_hana_timestamp(s)),
            None => cell.clone(),
        },
        Cell::Exact(s) if column_type.starts_with("DECIMAL") || DECIMAL.contains(&column_type) => {
            match decimal_f64(s) {
                Some(x) => Cell::Approx(float(x, false)),
                None => cell.clone(),
            }
        }
        _ => cell.clone(),
    }
}

/// Each column's kind: that of its first value that is not `NULL` (`None` if there is none).
pub fn kinds(width: usize, rows: &[Vec<Cell>]) -> Vec<Option<Kind>> {
    let mut kinds: Vec<Option<Kind>> = vec![None; width];
    for row in rows {
        for (slot, cell) in kinds.iter_mut().zip(row) {
            if slot.is_none() {
                *slot = cell.kind();
            }
        }
    }
    kinds
}

/// A value put into `kind` (the kind of its column on the reference side), with floats bit for
/// bit or, with `approximate`, to 13 significant digits. A value that does not fit the kind
/// becomes [`Cell::Other`], which equals no value of the reference side; so does every value of
/// a column whose kind is `None` (the reference has only `NULL`s there).
///
/// With `convert`, a value of another kind is converted where trex's scan gives it so (a
/// `DOUBLE` for an exact number, a text for a date or timestamp, a timestamp at midnight for a
/// date) or an engine without the type stores it so (`0`/`1` for a boolean): trex's topology,
/// and the seeds of engines that lack a type. Without it (a native pair, whose result is the
/// target's own type) those are [`Cell::Other`]: a value of the wrong type never equals one.
pub fn conform(cell: &Cell, kind: Option<Kind>, approximate: bool, convert: bool) -> Cell {
    let other = || match cell {
        Cell::Other(_) => cell.clone(),
        _ => Cell::Other(format!("{cell} as {kind:?}")),
    };
    let number = || -> Option<f64> {
        match cell {
            Cell::Exact(s) | Cell::Approx(s) => s.parse::<f64>().ok(),
            _ => None,
        }
    };
    match (kind, cell) {
        (_, Cell::Null) => Cell::Null,
        (Some(Kind::Exact), Cell::Exact(s)) => Cell::Exact(exact(s)),
        // A float's decimal text (Rust's `Display`), as a number.
        (Some(Kind::Exact), Cell::Approx(_)) if convert => {
            number().map_or_else(other, |x| Cell::Exact(exact(&x.to_string())))
        }
        (Some(Kind::Approx), Cell::Exact(_) | Cell::Approx(_)) => {
            number().map_or_else(other, |x| Cell::Approx(float(x, approximate)))
        }
        (Some(Kind::Bool), Cell::Bool(b)) => Cell::Bool(*b),
        (Some(Kind::Bool), Cell::Exact(s)) if convert => match exact(s).as_str() {
            "0" => Cell::Bool(false),
            "1" => Cell::Bool(true),
            _ => other(),
        },
        (Some(Kind::Text), Cell::Text(s)) => Cell::Text(s.clone()),
        (Some(Kind::Date), Cell::Date(s)) => Cell::Date(s.clone()),
        (Some(Kind::Date), Cell::Text(s)) if convert && s.len() == 10 => Cell::Date(s.clone()),
        (Some(Kind::Date), Cell::Timestamp(ts)) if convert => {
            match ts.strip_suffix(" 00:00:00.000000") {
                Some(day) => Cell::Date(day.to_string()),
                None => other(),
            }
        }
        (Some(Kind::Timestamp), Cell::Timestamp(ts)) => Cell::Timestamp(ts.clone()),
        (Some(Kind::Timestamp), Cell::Date(d)) => Cell::Timestamp(format!("{d} 00:00:00.000000")),
        (Some(Kind::Timestamp), Cell::Text(s)) if convert && s.len() == 10 => {
            Cell::Timestamp(format!("{s} 00:00:00.000000"))
        }
        (Some(Kind::Timestamp), Cell::Text(s)) if convert && s.len() >= 19 => {
            Cell::Timestamp(match s.split_once('.') {
                Some((head, frac)) if frac.len() <= 6 => format!("{head}.{frac:0<6}"),
                Some(_) => s.clone(),
                None => format!("{s}.000000"),
            })
        }
        _ => other(),
    }
}

/// Rows put into `kinds` ([`conform`], converting with `convert`), sorted unless `ordered`.
pub fn conform_rows(
    rows: &[Vec<Cell>],
    kinds: &[Option<Kind>],
    approximate: bool,
    ordered: bool,
    convert: bool,
) -> Vec<Vec<Cell>> {
    let mut out: Vec<Vec<Cell>> = rows
        .iter()
        .map(|row| {
            row.iter()
                .enumerate()
                .map(|(i, c)| conform(c, kinds.get(i).copied().flatten(), approximate, convert))
                .collect()
        })
        .collect();
    if !ordered {
        out.sort();
    }
    out
}

/// An error of a statement run with parameter values: its kind (DuckDB's `… Error`, HANA's
/// `[code]`) without its message, which may quote a value. Unchanged without bound values.
pub fn withheld(e: String, binds: &[Bound]) -> String {
    if binds.is_empty() {
        return e;
    }
    let kind = match e.strip_prefix('[') {
        Some(rest) => rest.split_once(']').map(|(code, _)| format!("[{code}]")),
        None => e.split_once(':').map(|(kind, _)| kind.to_string()),
    };
    format!(
        "{} (message withheld: the statement ran with parameter values)",
        kind.unwrap_or_else(|| "error".to_string())
    )
}
