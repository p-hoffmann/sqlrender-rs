mod common;
use common::exec::{assert_result, load_script, prepare, Script};
use duckdb::types::{TimeUnit, Value};
use duckdb::Connection;
use sqlrender_core::{split::split_sql, translate, TargetDialect, TranslateOptions};

fn cell(v: Value) -> Option<String> {
    Some(match v {
        Value::Null => return None,
        Value::Boolean(b) => b.to_string(),
        Value::TinyInt(n) => n.to_string(),
        Value::SmallInt(n) => n.to_string(),
        Value::Int(n) => n.to_string(),
        Value::BigInt(n) => n.to_string(),
        Value::HugeInt(n) => n.to_string(),
        Value::UTinyInt(n) => n.to_string(),
        Value::USmallInt(n) => n.to_string(),
        Value::UInt(n) => n.to_string(),
        Value::UBigInt(n) => n.to_string(),
        Value::Float(n) => n.to_string(),
        Value::Double(n) => n.to_string(),
        Value::Decimal(d) => d.to_string(),
        Value::Text(s) => s,
        Value::Date32(days) => {
            let (y, m, d) = civil_from_days(days as i64);
            format!("{y:04}-{m:02}-{d:02}")
        }
        Value::Timestamp(unit, t) => {
            let secs = match unit {
                TimeUnit::Second => t,
                TimeUnit::Millisecond => t / 1_000,
                TimeUnit::Microsecond => t / 1_000_000,
                TimeUnit::Nanosecond => t / 1_000_000_000,
            };
            let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
            let rem = secs.rem_euclid(86_400);
            format!(
                "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}",
                rem / 3600,
                rem % 3600 / 60,
                rem % 60
            )
        }
        other => panic!("unsupported DuckDB value {other:?}"),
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

fn run(name: &str, target: TargetDialect, label: &str) {
    let script: Script = load_script(name);
    let stmts = prepare(&script, target, "main");
    let conn = Connection::open_in_memory().unwrap();
    let (last, init) = stmts.split_last().expect("no statements");
    for s in init {
        conn.execute_batch(s)
            .unwrap_or_else(|e| panic!("{name} on {label}: {e}\nstatement: {s}"));
    }
    let mut stmt = conn
        .prepare(last)
        .unwrap_or_else(|e| panic!("{name} on {label}: {e}\nstatement: {last}"));
    let mut rows = stmt
        .query([])
        .unwrap_or_else(|e| panic!("{name} on {label}: {e}\nstatement: {last}"));
    let mut data: Vec<Vec<Option<String>>> = Vec::new();
    let mut ncols = 0;
    while let Some(row) = rows.next().unwrap() {
        let stmt_ref = row.as_ref();
        ncols = stmt_ref.column_count();
        data.push(
            (0..ncols)
                .map(|i| cell(row.get::<_, Value>(i).unwrap()))
                .collect(),
        );
    }
    drop(rows);
    let ncols = if ncols == 0 {
        stmt.column_count()
    } else {
        ncols
    };
    let header: Vec<Option<String>> = (0..ncols)
        .map(|i| Some(stmt.column_name(i).unwrap().to_string()))
        .collect();
    let mut actual = vec![header];
    actual.extend(data);
    assert_result(&script, label, actual);
}

macro_rules! exec_tests {
    ($($name:ident),*) => {$(
        mod $name {
            use super::*;
            #[test]
            fn duckdb() { run(stringify!($name), TargetDialect::DuckDb, "duckdb"); }
            #[test]
            fn trexdb() { run(stringify!($name), TargetDialect::TrexDb, "trexdb"); }
        }
    )*};
}

exec_tests!(
    obs_periods,
    concept_labels,
    visit_windows,
    drug_totals,
    dateadd_month_end,
    datediff_time_units,
    datefromparts_month_start
);

mod datediff_month_boundary {
    use super::*;
    #[test]
    #[ignore = "DATEDIFF(month): elapsed (SqlRender parity) vs SQL Server boundary counting"]
    fn duckdb() {
        run("datediff_month_boundary", TargetDialect::DuckDb, "duckdb");
    }
    #[test]
    #[ignore = "DATEDIFF(month): elapsed (SqlRender parity) vs SQL Server boundary counting"]
    fn trexdb() {
        run("datediff_month_boundary", TargetDialect::TrexDb, "trexdb");
    }
}

/// `tsql` translated for `target` and run on a new in-memory database: the rows of the last
/// statement.
fn translated_rows(tsql: &str, target: TargetDialect) -> Vec<Vec<Option<String>>> {
    let out = translate(tsql, target, &TranslateOptions::default())
        .unwrap_or_else(|e| panic!("translate {tsql}: {e}"));
    let stmts: Vec<String> = split_sql(&out)
        .into_iter()
        .map(|s| s.trim().trim_end_matches(';').trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let conn = Connection::open_in_memory().unwrap();
    let (last, init) = stmts.split_last().expect("no statements");
    for s in init {
        conn.execute_batch(s)
            .unwrap_or_else(|e| panic!("{target:?}: {e}\nstatement: {s}"));
    }
    let mut stmt = conn
        .prepare(last)
        .unwrap_or_else(|e| panic!("{target:?}: {e}\nstatement: {last}"));
    let mut rows = stmt
        .query([])
        .unwrap_or_else(|e| panic!("{target:?}: {e}\nstatement: {last}"));
    let mut data = Vec::new();
    while let Some(row) = rows.next().unwrap() {
        let n = row.as_ref().column_count();
        data.push(
            (0..n)
                .map(|i| cell(row.get::<_, Value>(i).unwrap()))
                .collect(),
        );
    }
    data
}

fn some(v: &str) -> Option<String> {
    Some(v.to_string())
}

/// `JOIN LATERAL … ON TRUE` and `LEFT JOIN LATERAL … ON TRUE` run with their own semantics
/// (the condition is not moved into a wrapping subquery).
#[test]
fn lateral_join_on_true() {
    let setup = "CREATE TABLE t (id INT); CREATE TABLE u (id INT, b INT); \
                 INSERT INTO t (id) VALUES (1), (2); INSERT INTO u (id, b) VALUES (1, 10), (1, 11);";
    let inner = "(SELECT u.b FROM u WHERE u.id = t.id)";
    for target in [TargetDialect::DuckDb, TargetDialect::TrexDb] {
        assert_eq!(
            translated_rows(
                &format!(
                    "{setup} SELECT t.id, x.b FROM t JOIN LATERAL {inner} x ON TRUE ORDER BY t.id, x.b;"
                ),
                target
            ),
            vec![vec![some("1"), some("10")], vec![some("1"), some("11")]],
            "{target:?}"
        );
        assert_eq!(
            translated_rows(
                &format!(
                    "{setup} SELECT t.id, x.b FROM t LEFT JOIN LATERAL {inner} x ON TRUE \
                     ORDER BY t.id, x.b;"
                ),
                target
            ),
            vec![
                vec![some("1"), some("10")],
                vec![some("1"), some("11")],
                vec![some("2"), None]
            ],
            "{target:?}"
        );
    }
}

/// `IS [NOT] TRUE` / `IS [NOT] FALSE` against a `BOOLEAN` column, with a `NULL` row.
#[test]
fn boolean_tests_on_a_boolean_column() {
    let setup = "CREATE TABLE b (id INT, b BOOLEAN); \
                 INSERT INTO b (id, b) VALUES (1, TRUE), (2, FALSE), (3, NULL);";
    for target in [TargetDialect::DuckDb, TargetDialect::TrexDb] {
        for (test, want) in [
            ("IS TRUE", vec!["1"]),
            ("IS NOT TRUE", vec!["2", "3"]),
            ("IS FALSE", vec!["2"]),
            ("IS NOT FALSE", vec!["1", "3"]),
        ] {
            let rows = translated_rows(
                &format!("{setup} SELECT id FROM b WHERE b.b {test} ORDER BY id;"),
                target,
            );
            let want: Vec<Vec<Option<String>>> = want.iter().map(|v| vec![some(v)]).collect();
            assert_eq!(rows, want, "{target:?}: b {test}");
        }
    }
}
