//! Runs the `fixtures/exec` scripts, translated for `sqlite` and `sqlite extended`, on an
//! in-memory SQLite database (bundled with `rusqlite`, so no server is needed).
//!
//! SQLite has no date type: the translation stores a date as seconds since 1970 (SqlRender's
//! and DatabaseConnector's representation), so a numeric cell in a column whose expected cells
//! are dates is read back as that date, as DatabaseConnector does for its date columns.
//!
//! `sqlite extended` is SQLite with the extension functions DatabaseConnector users load. Its
//! run registers exactly the functions SqlRender's `sqlite extended` rules call that this
//! SQLite build lacks; the list is derived from the recorded SqlRender translations of those
//! rules (`fixtures/sqlrender/patterns.json`, one case per `sqlite extended` row of SqlRender's
//! `replacementPatterns.csv`), never written by hand. The plain `sqlite` run registers nothing.

mod common;
use common::exec::{assert_result, load_script, prepare, Script};
use rusqlite::functions::{Aggregate, Context, FunctionFlags};
use rusqlite::types::ValueRef;
use rusqlite::Connection;
use sqlrender_core::TargetDialect;
use std::collections::BTreeSet;

fn cell(v: ValueRef<'_>) -> Option<String> {
    Some(match v {
        ValueRef::Null => return None,
        ValueRef::Integer(n) => n.to_string(),
        ValueRef::Real(x) => x.to_string(),
        ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
        ValueRef::Blob(b) => panic!("unexpected BLOB cell {b:?}"),
    })
}

/// Days since 1970-01-01 to (year, month, day) (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, i64, i64) {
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

fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

/// Seconds since 1970 as `YYYY-MM-DD[ hh:mm:ss]` (the time only when it is not midnight).
fn date_from_unix(secs: f64) -> String {
    let secs = secs.round() as i64;
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let rem = secs.rem_euclid(86_400);
    if rem == 0 {
        format!("{y:04}-{m:02}-{d:02}")
    } else {
        format!(
            "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}",
            rem / 3600,
            rem % 3600 / 60,
            rem % 60
        )
    }
}

/// The dates in `rows` (no header): a numeric cell where every expected cell of its column is a
/// date.
fn read_dates(script: &Script, rows: &mut [Vec<Option<String>>]) {
    let ncols = script.expected.first().map_or(0, Vec::len);
    for col in 0..ncols {
        let cells = script.expected[1..].iter().map(|r| r[col].as_str());
        let mut cells = cells.filter(|c| *c != common::exec::NULL_MARKER).peekable();
        if cells.peek().is_none() || !cells.all(is_date) {
            continue;
        }
        for row in rows.iter_mut() {
            if let Some(v) = row.get_mut(col).and_then(Option::as_mut) {
                if let Ok(secs) = v.parse::<f64>() {
                    *v = date_from_unix(secs);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The extension functions of `sqlite extended`

/// Implementations of the extension functions (as SQLite's `extension-functions.c`, which
/// RSQLite bundles, defines them) that the derived list may name.
fn register(conn: &Connection, name: &str) {
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    match name {
        // The natural logarithm.
        "LOG" => conn.create_scalar_function("LOG", 1, flags, |ctx: &Context<'_>| {
            Ok(ctx.get::<Option<f64>>(0)?.map(f64::ln))
        }),
        // The sample variance.
        "VARIANCE" => conn.create_aggregate_function("VARIANCE", 1, flags, Variance),
        other => panic!(
            "the sqlite extended rules call {other}, which this SQLite build lacks and the test \
             cannot provide; add an implementation"
        ),
    }
    .unwrap_or_else(|e| panic!("register {name}: {e}"));
}

struct Variance;

impl Aggregate<(u64, f64, f64), Option<f64>> for Variance {
    fn init(&self, _: &mut Context<'_>) -> rusqlite::Result<(u64, f64, f64)> {
        Ok((0, 0.0, 0.0))
    }

    /// Welford's update of (count, mean, sum of squared deviations).
    fn step(&self, ctx: &mut Context<'_>, acc: &mut (u64, f64, f64)) -> rusqlite::Result<()> {
        if let Some(x) = ctx.get::<Option<f64>>(0)? {
            acc.0 += 1;
            let delta = x - acc.1;
            acc.1 += delta / acc.0 as f64;
            acc.2 += delta * (x - acc.1);
        }
        Ok(())
    }

    fn finalize(
        &self,
        _: &mut Context<'_>,
        acc: Option<(u64, f64, f64)>,
    ) -> rusqlite::Result<Option<f64>> {
        Ok(acc
            .filter(|a| a.0 > 1)
            .map(|(n, _, m2)| m2 / (n - 1) as f64))
    }
}

/// Function names called in SqlRender's `sqlite extended` translations
/// (`fixtures/sqlrender/patterns.json`) that a plain connection does not know.
fn extension_functions() -> BTreeSet<String> {
    #[derive(serde::Deserialize)]
    struct Case {
        dialect: String,
        expected: Option<String>,
    }
    let fx = common::load::<Case>("sqlrender/patterns.json");
    let mut names = BTreeSet::new();
    for c in fx.cases.iter().filter(|c| c.dialect == "sqlite extended") {
        let Some(sql) = &c.expected else { continue };
        let b = sql.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'\'' {
                // Skip string literals.
                i += 1;
                while i < b.len() && b[i] != b'\'' {
                    i += 1;
                }
                i += 1;
                continue;
            }
            if b[i].is_ascii_alphabetic() || b[i] == b'_' {
                let start = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                let word = &sql[start..i];
                // `c1`, `t1`, …: the recorder's placeholder names (tables, columns).
                let placeholder = word.len() > 1
                    && matches!(word.as_bytes()[0], b'c' | b't')
                    && word[1..].bytes().all(|d| d.is_ascii_digit());
                let mut j = i;
                while j < b.len() && b[j] == b' ' {
                    j += 1;
                }
                if !placeholder && b.get(j) == Some(&b'(') {
                    names.insert(word.to_ascii_uppercase());
                }
                continue;
            }
            i += 1;
        }
    }
    assert!(
        !names.is_empty(),
        "no sqlite extended cases in patterns.json"
    );
    let plain = Connection::open_in_memory().unwrap();
    names
        .into_iter()
        .filter(|name| {
            plain
                .prepare(&format!("SELECT {name}()"))
                .err()
                .is_some_and(|e| e.to_string().contains("no such function"))
        })
        .collect()
}

#[test]
fn extension_function_list_is_derived() {
    let names: Vec<String> = extension_functions().into_iter().collect();
    // Pinned so that a change to the recorded rules shows up here.
    assert_eq!(names, ["LOG", "VARIANCE"]);
}

// ---------------------------------------------------------------------------------------------

fn run(name: &str, target: TargetDialect) {
    let label = target.name();
    let script = load_script(name);
    let stmts = prepare(&script, target, "main");
    let conn = Connection::open_in_memory().unwrap();
    if target == TargetDialect::SqliteExtended {
        for f in extension_functions() {
            register(&conn, &f);
        }
    }
    let (last, init) = stmts.split_last().expect("no statements");
    for s in init {
        conn.execute_batch(s)
            .unwrap_or_else(|e| panic!("{name} on {label}: {e}\nstatement: {s}"));
    }
    let mut stmt = conn
        .prepare(last)
        .unwrap_or_else(|e| panic!("{name} on {label}: {e}\nstatement: {last}"));
    let header: Vec<Option<String>> = stmt
        .column_names()
        .into_iter()
        .map(|c| Some(c.to_string()))
        .collect();
    let ncols = header.len();
    let mut rows = stmt
        .query([])
        .unwrap_or_else(|e| panic!("{name} on {label}: {e}\nstatement: {last}"));
    let mut data: Vec<Vec<Option<String>>> = Vec::new();
    while let Some(row) = rows.next().unwrap() {
        data.push((0..ncols).map(|i| cell(row.get_ref(i).unwrap())).collect());
    }
    read_dates(&script, &mut data);
    let mut actual = vec![header];
    actual.extend(data);
    assert_result(&script, label, actual);
}

macro_rules! exec_tests {
    ($($name:ident),*) => {$(
        mod $name {
            use super::*;
            #[test]
            fn sqlite() { run(stringify!($name), TargetDialect::Sqlite); }
            #[test]
            fn sqlite_extended() { run(stringify!($name), TargetDialect::SqliteExtended); }
        }
    )*};
}

exec_tests!(obs_periods, concept_labels, visit_windows, drug_totals);

mod datediff_month_boundary {
    use super::*;
    #[test]
    #[ignore = "DATEDIFF(month): elapsed (SqlRender parity) vs SQL Server boundary counting"]
    fn sqlite() {
        run("datediff_month_boundary", TargetDialect::Sqlite);
    }
    #[test]
    #[ignore = "DATEDIFF(month): elapsed (SqlRender parity) vs SQL Server boundary counting"]
    fn sqlite_extended() {
        run("datediff_month_boundary", TargetDialect::SqliteExtended);
    }
}
