//! Runs the `fixtures/exec` scripts, translated for `sqlite` and `sqlite extended`, on an
//! in-memory SQLite database (bundled with `rusqlite`, so no server is needed).
//!
//! Both targets are what DatabaseConnector reaches through RSQLite, which loads SQLite's
//! extension functions (`LOG` as the natural log, `VARIANCE`, …) on every connection. Both runs
//! register the functions SqlRender's sqlite rules call that this SQLite build lacks; the list
//! is derived from the recorded SqlRender translations (`fixtures/sqlrender/patterns.json`, the
//! `sqlite` and `sqlite extended` rows of SqlRender's `replacementPatterns.csv`), never written
//! by hand.
//!
//! **Dates on `sqlite`.** SQLite has no date type. DatabaseConnector stores a date as seconds
//! since 1970 when it loads data for `sqlite`, and SqlRender's date rules read that
//! representation. The scripts insert date literals, which SQLite keeps as text, so the harness
//! stores them as DatabaseConnector would: after each `INSERT`, a text value in a column
//! declared `DATE` becomes its seconds since 1970 (a seeding step of the test, not a
//! translation rule). A `DATETIME` column is translated as `REAL` (SqlRender's rule): a text
//! value there becomes its seconds since 1970 too, fraction of a second (to the millisecond)
//! kept, as DatabaseConnector stores a date-time. Result columns holding dates are declared per script
//! (`common::exec::date_columns`); a cell there must be a whole number of seconds and is
//! compared as the date it encodes. Any other value (text, a fraction of a second) is shown
//! marked and fails the comparison.
//!
//! **Dates on `sqlite extended`.** SqlRender has no date rules for it (RSQLite's extended types
//! store a date as days), so date syntax is left as T-SQL and the scripts that need it are
//! ignored there. The other scripts run on both targets.

mod common;
use common::exec::{
    assert_result, date_columns, date_from_unix, load_script, normalise_cell, prepare,
};
use rusqlite::functions::{Aggregate, Context, FunctionFlags};
use rusqlite::types::Value;
use rusqlite::Connection;
use sqlrender_core::{translate, TargetDialect, TranslateOptions};
use std::collections::BTreeSet;

const NO_DATE_RULES: &str = "SqlRender emits no date rules for sqlite extended (parity)";

fn cell(v: &Value) -> Option<String> {
    Some(match v {
        Value::Null => return None,
        Value::Integer(n) => n.to_string(),
        Value::Real(x) => x.to_string(),
        Value::Text(t) => t.clone(),
        Value::Blob(b) => panic!("unexpected BLOB cell {b:?}"),
    })
}

/// A cell of a date column: a whole number of seconds since 1970 as `YYYY-MM-DD[ hh:mm:ss]`.
/// Any other value is returned marked, so that it cannot equal an expected date.
fn date_cell(v: &Value) -> Option<String> {
    let secs = match v {
        Value::Null => return None,
        Value::Integer(n) => Some(*n),
        Value::Real(x) if x.fract() == 0.0 && x.abs() < 1e15 => Some(*x as i64),
        _ => None,
    };
    Some(match secs {
        Some(s) => date_from_unix(s),
        None => format!("<not seconds since 1970: {v:?}>"),
    })
}

/// DatabaseConnector's `sqlite` storage of dates: every text value in a `DATE` column of a
/// table as seconds since 1970, and in a `REAL` column (a translated `DATETIME`) as seconds
/// since 1970 to the millisecond. `REAL` affinity has already made numeric text a number, so
/// any text left there must be a date-time.
fn store_dates_as_seconds(conn: &Connection) {
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for table in tables {
        let columns: Vec<(String, String)> = conn
            .prepare(&format!("PRAGMA table_info(\"{table}\")"))
            .unwrap()
            .query_map([], |r| Ok((r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for (column, ty) in columns {
            let seconds = if ty.eq_ignore_ascii_case("DATE") {
                format!("CAST(STRFTIME('%s', \"{column}\") AS REAL)")
            } else if ty.eq_ignore_ascii_case("REAL") {
                // JULIANDAY keeps the fraction; its double is exact to well under 1 ms.
                format!("ROUND((JULIANDAY(\"{column}\") - 2440587.5) * 86400.0, 3)")
            } else {
                continue;
            };
            let text = format!("typeof(\"{column}\") = 'text'");
            let bad: i64 = conn
                .query_row(
                    &format!(
                        "SELECT COUNT(*) FROM \"{table}\" WHERE {text} \
                         AND STRFTIME('%s', \"{column}\") IS NULL"
                    ),
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(bad, 0, "{table}.{column}: a text value that is not a date");
            conn.execute(
                &format!("UPDATE \"{table}\" SET \"{column}\" = {seconds} WHERE {text}"),
                [],
            )
            .unwrap();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// RSQLite's extension functions

/// Implementations of the extension functions (as SQLite's `extension-functions.c`, which
/// RSQLite loads, defines them) that the derived list may name.
fn register(conn: &Connection, name: &str) {
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    match name {
        "CEIL" => conn.create_scalar_function("CEIL", 1, flags, |ctx: &Context<'_>| {
            Ok(ctx.get::<Option<f64>>(0)?.map(f64::ceil))
        }),
        // The natural logarithm.
        "LOG" => conn.create_scalar_function("LOG", 1, flags, |ctx: &Context<'_>| {
            Ok(ctx.get::<Option<f64>>(0)?.map(f64::ln))
        }),
        // The sample variance.
        "VARIANCE" => conn.create_aggregate_function("VARIANCE", 1, flags, Variance),
        other => panic!(
            "the sqlite rules call {other}, which this SQLite build lacks and the test cannot \
             provide; add an implementation"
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

/// Function names called in SqlRender's `sqlite` and `sqlite extended` translations
/// (`fixtures/sqlrender/patterns.json`) that a plain connection does not know.
fn extension_functions() -> BTreeSet<String> {
    #[derive(serde::Deserialize)]
    struct Case {
        dialect: String,
        expected: Option<String>,
    }
    let fx = common::load::<Case>("sqlrender/patterns.json");
    let mut names = BTreeSet::new();
    let sqlite = |d: &str| d == "sqlite" || d == "sqlite extended";
    for c in fx.cases.iter().filter(|c| sqlite(&c.dialect)) {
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
    assert!(!names.is_empty(), "no sqlite cases in patterns.json");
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
    assert_eq!(names, ["CEIL", "LOG", "VARIANCE"]);
}

#[test]
fn extension_functions_behave_as_rsqlites() {
    let conn = Connection::open_in_memory().unwrap();
    for f in extension_functions() {
        register(&conn, &f);
    }
    let (ceil, ln, var): (f64, f64, f64) = conn
        .query_row(
            "SELECT CEIL(1.2), LOG(2.718281828459045), VARIANCE(x) \
             FROM (SELECT 1.0 AS x UNION ALL SELECT 2.0 UNION ALL SELECT 3.0)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(ceil, 2.0);
    assert!((ln - 1.0).abs() < 1e-12, "LOG is the natural log: {ln}");
    assert_eq!(var, 1.0);
}

/// A wrong result that the earlier heuristic (convert numeric cells of columns whose expected
/// cells look like dates, leave the rest to the shared normalisation) accepted: a date column
/// returned as text, or a fraction of a second off (it rounded).
#[test]
fn date_columns_accept_only_whole_seconds() {
    let expected = "2020-02-14";
    // Before: a text cell went through the shared normalisation unchanged and matched.
    assert_eq!(normalise_cell(Some(expected)), expected);
    assert_eq!(normalise_cell(Some("2020-02-14 00:00:00")), expected);
    // Now: rejected.
    for wrong in [
        Value::Text(expected.to_string()),
        Value::Text(format!("{expected} 00:00:00")),
        Value::Real(1_581_638_400.4),
    ] {
        let got = date_cell(&wrong).unwrap();
        assert_ne!(normalise_cell(Some(&got)), expected, "{wrong:?}");
    }
    assert_eq!(date_cell(&Value::Real(1_581_638_400.0)).unwrap(), expected);
    assert_eq!(date_cell(&Value::Integer(1_581_638_400)).unwrap(), expected);
}

/// The ignored `sqlite extended` date scripts would fail as SqlRender's output does: the T-SQL
/// date syntax is left as written.
#[test]
fn extended_leaves_date_syntax_as_written() {
    for name in [
        "obs_periods",
        "visit_windows",
        "drug_totals",
        "dateadd_month_end",
    ] {
        let sql = prepare(&load_script(name), TargetDialect::SqliteExtended, "main").join(";\n");
        assert!(
            sql.contains("DATEDIFF(") || sql.contains("DATEADD("),
            "{name}: {NO_DATE_RULES}, so its date functions stay T-SQL:\n{sql}"
        );
    }
}

/// DataQualityDashboard test-executeDqChecks.R "Execute observation period overlap check":
/// the test inserts overlapping observation periods with SQLite's own
/// `strftime('%s', '2020-01-01')`, which must keep its argument order (reversed, it is NULL
/// and the `NOT NULL` date column rejects it), then runs DQD's
/// table_observation_period_overlap.sql (rendered without a cohort, schema `main`).
#[test]
fn dqd_observation_period_overlap() {
    let sqlite = |sql: &str| {
        translate(sql, TargetDialect::Sqlite, &TranslateOptions::default())
            .unwrap_or_else(|e| panic!("{sql}\n=> {e:?}"))
            .trim()
            .trim_end_matches(';')
            .to_string()
    };
    let conn = Connection::open_in_memory().unwrap();
    for f in extension_functions() {
        register(&conn, &f);
    }
    conn.execute_batch(
        "CREATE TABLE observation_period (observation_period_id INTEGER NOT NULL, \
         person_id INTEGER NOT NULL, observation_period_start_date DATE NOT NULL, \
         observation_period_end_date DATE NOT NULL, period_type_concept_id INTEGER NOT NULL);
         INSERT INTO observation_period VALUES (1, 2, 1262304000, 1293753600, 44814724);",
    )
    .unwrap();
    let insert = sqlite(
        "INSERT INTO observation_period (observation_period_id, person_id, observation_period_start_date, observation_period_end_date, period_type_concept_id)
     VALUES
     (999999, 1, strftime('%s', '2020-01-01'), strftime('%s', '2020-06-30'), 44814724),
     (999998, 1, strftime('%s', '2020-04-01'), strftime('%s', '2020-12-31'), 44814724);",
    );
    conn.execute_batch(&insert)
        .unwrap_or_else(|e| panic!("{e}\nstatement: {insert}"));
    let mut stmt = conn
        .prepare(
            "SELECT observation_period_start_date, observation_period_end_date \
             FROM observation_period WHERE person_id = 1 ORDER BY observation_period_id",
        )
        .unwrap();
    let dates: Vec<(Option<i64>, Option<i64>)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    // 2020-04-01, 2020-12-31 and 2020-01-01, 2020-06-30 as seconds since 1970.
    assert_eq!(
        dates,
        [
            (Some(1_585_699_200), Some(1_609_372_800)),
            (Some(1_577_836_800), Some(1_593_475_200)),
        ],
        "{insert}"
    );
    let check = sqlite(
        "SELECT 
	num_violated_rows, 
	CASE 
		WHEN denominator.num_rows = 0 THEN 0 
		ELSE 1.0*num_violated_rows/denominator.num_rows 
	END AS pct_violated_rows, 
    denominator.num_rows AS num_denominator_rows
FROM
(
	SELECT 
		COUNT_BIG(violated_rows.person_id) AS num_violated_rows
	FROM
	(
		/*violatedRowsBegin*/
		SELECT DISTINCT
			cdmTable.person_id 
		FROM main.observation_period cdmTable
		JOIN main.observation_period cdmTable2 
		    ON cdmTable.person_id = cdmTable2.person_id
		    AND cdmTable.observation_period_id != cdmTable2.observation_period_id
		WHERE (cdmTable.observation_period_start_date <= cdmTable2.observation_period_end_date 
		    AND cdmTable.observation_period_end_date >= cdmTable2.observation_period_start_date)
		    OR (DATEADD(day, 1, cdmTable.observation_period_end_date) = cdmTable2.observation_period_start_date)
		    OR (DATEADD(day, 1, cdmTable2.observation_period_end_date) = cdmTable.observation_period_start_date)
		/*violatedRowsEnd*/
	) violated_rows
) violated_row_count,
( 
	SELECT 
		COUNT_BIG(DISTINCT cdmTable.person_id) AS num_rows
	FROM main.observation_period cdmTable
) denominator
;",
    );
    let violated: i64 = conn
        .query_row(&check, [], |r| r.get(0))
        .unwrap_or_else(|e| panic!("{e}\nstatement: {check}"));
    // Person 1's periods overlap; person 2 has one period. (The denominator is not checked
    // here: `COUNT_BIG(DISTINCT …)` loses its `DISTINCT` on SQLite, a separate defect.)
    assert_eq!(violated, 1, "{check}");
}

// ---------------------------------------------------------------------------------------------

fn run(name: &str, target: TargetDialect) {
    let label = target.name();
    let script = load_script(name);
    let stmts = prepare(&script, target, "main");
    let conn = Connection::open_in_memory().unwrap();
    for f in extension_functions() {
        register(&conn, &f);
    }
    let (last, init) = stmts.split_last().expect("no statements");
    for s in init {
        conn.execute_batch(s)
            .unwrap_or_else(|e| panic!("{name} on {label}: {e}\nstatement: {s}"));
        let insert = s.trim_start().to_ascii_uppercase().starts_with("INSERT");
        if target == TargetDialect::Sqlite && insert {
            store_dates_as_seconds(&conn);
        }
    }
    let mut stmt = conn
        .prepare(last)
        .unwrap_or_else(|e| panic!("{name} on {label}: {e}\nstatement: {last}"));
    let header: Vec<String> = stmt
        .column_names()
        .into_iter()
        .map(str::to_string)
        .collect();
    let dates = date_columns(name);
    for d in dates {
        assert!(
            header.iter().any(|h| h.eq_ignore_ascii_case(d)),
            "{name}: no result column {d}"
        );
    }
    let is_date: Vec<bool> = header
        .iter()
        .map(|h| dates.iter().any(|d| h.eq_ignore_ascii_case(d)))
        .collect();
    let mut rows = stmt
        .query([])
        .unwrap_or_else(|e| panic!("{name} on {label}: {e}\nstatement: {last}"));
    let mut actual = vec![header.iter().cloned().map(Some).collect::<Vec<_>>()];
    while let Some(row) = rows.next().unwrap() {
        let values = (0..header.len()).map(|i| {
            let v: Value = row.get(i).unwrap();
            if is_date[i] {
                date_cell(&v)
            } else {
                cell(&v)
            }
        });
        actual.push(values.collect());
    }
    assert_result(&script, label, actual);
}

/// Scripts without date functions: both targets.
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

/// Scripts with date functions: `sqlite` only (see [`NO_DATE_RULES`]).
macro_rules! exec_date_tests {
    ($($name:ident),*) => {$(
        mod $name {
            use super::*;
            #[test]
            fn sqlite() { run(stringify!($name), TargetDialect::Sqlite); }
            #[test]
            #[ignore = "SqlRender emits no date rules for sqlite extended (parity)"]
            fn sqlite_extended() { run(stringify!($name), TargetDialect::SqliteExtended); }
        }
    )*};
}

exec_tests!(concept_labels, distinct_denominator);
exec_date_tests!(
    obs_periods,
    visit_windows,
    drug_totals,
    dateadd_month_end,
    datediff_time_units,
    after_birth,
    postcoord_window
);

mod datediff_month_boundary {
    use super::*;
    #[test]
    #[ignore = "DATEDIFF(month): elapsed (SqlRender parity) vs SQL Server boundary counting"]
    fn sqlite() {
        run("datediff_month_boundary", TargetDialect::Sqlite);
    }
    #[test]
    #[ignore = "SqlRender emits no date rules for sqlite extended (parity)"]
    fn sqlite_extended() {
        run("datediff_month_boundary", TargetDialect::SqliteExtended);
    }
}
