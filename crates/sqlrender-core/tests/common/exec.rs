#![allow(dead_code)]
//! Shared helpers for the real-database execution tests (`exec_duckdb`, `exec_postgres`,
//! `exec_sqlite`, `exec_mssql`, `exec_oracle`, `exec_spark`, `exec_bigquery`, `exec_hive`).
//!
//! Corpus: `fixtures/exec/<name>.sql` (T-SQL, OHDSI style, last statement is a `SELECT ... ORDER BY`)
//! with `<name>.expected.csv` (header row + result rows, written by hand from SQL Server semantics).
//!
//! Result sets are compared as lists of rows of strings after normalisation:
//! * NULL becomes `\N`;
//! * dates (and timestamps at midnight) become `YYYY-MM-DD`;
//! * numbers lose a trailing `.0`/`.00` decimal part (integers print without decimals);
//! * the header row is compared lower-cased (PostgreSQL folds unquoted identifiers).

use sqlrender_core::{
    render::render, split::split_sql, translate, TargetDialect, TranslateOptions,
};
use std::path::PathBuf;

pub const NULL_MARKER: &str = "\\N";

pub struct Script {
    pub name: String,
    pub sql: String,
    /// Header row followed by the data rows.
    pub expected: Vec<Vec<String>>,
}

pub fn load_script(name: &str) -> Script {
    let dir = super::fixtures_dir().join("exec");
    let sql = std::fs::read_to_string(dir.join(format!("{name}.sql")))
        .unwrap_or_else(|e| panic!("read {name}.sql: {e}"));
    let csv_path: PathBuf = dir.join(format!("{name}.expected.csv"));
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .from_path(&csv_path)
        .unwrap_or_else(|e| panic!("open {csv_path:?}: {e}"));
    let expected = reader
        .records()
        .map(|r| r.unwrap().iter().map(str::to_string).collect())
        .collect();
    Script {
        name: name.to_string(),
        sql,
        expected,
    }
}

/// The result columns of each script that hold dates. A harness whose driver does not say
/// which cells are dates (SQLite stores them as numbers) reads these columns as dates; one whose
/// driver does (SQL Server's `DATE` / `DATETIME` / `DATETIME2`) checks that exactly these
/// columns come back as dates. Either way a date in the wrong column, or a non-date in a date
/// column, fails the comparison.
pub fn date_columns(script: &str) -> &'static [&'static str] {
    match script {
        "visit_windows" => &["first_window_end", "last_month_end"],
        "dateadd_month_end" => &["shifted"],
        _ => &[],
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

/// Seconds since 1970 as `YYYY-MM-DD[ hh:mm:ss]` (the time only when it is not midnight).
pub fn date_from_unix(secs: i64) -> String {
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

/// Render with `cdm_database_schema`, translate, split into single statements (no trailing `;`).
pub fn prepare(script: &Script, target: TargetDialect, schema: &str) -> Vec<String> {
    translated_statements(script, target, schema, &TranslateOptions::default())
        .into_iter()
        .map(|s| s.trim_end_matches(';').trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// [`prepare`] with translation options, for Oracle, Spark, Hive, BigQuery and IRIS: a PL/SQL
/// block keeps the `;` after its `END` (PL/SQL needs it; `split_sql` keeps it, as SqlRender's
/// `splitSql` does), any other statement loses its `;`, and comment lines (the `--HINT` lines, SqlRender's
/// comments for `UPDATE STATISTICS` and for Spark's and BigQuery's indexes) are left out, so a
/// statement starts with its keyword and a comment alone is no statement.
pub fn prepare_statements(
    script: &Script,
    target: TargetDialect,
    schema: &str,
    opts: &TranslateOptions,
) -> Vec<String> {
    translated_statements(script, target, schema, opts)
        .into_iter()
        .map(|s| {
            let code: Vec<&str> = s
                .lines()
                .filter(|l| !l.trim_start().starts_with("--"))
                .collect();
            let code = code.join("\n");
            let code = code.trim();
            let block = code.starts_with("BEGIN") && code.ends_with("END;");
            if block {
                code.to_string()
            } else {
                code.trim_end_matches(';').trim().to_string()
            }
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// Render with `cdm_database_schema`, translate with `opts`, split into single statements
/// (trimmed, `;` as `split_sql` leaves it).
fn translated_statements(
    script: &Script,
    target: TargetDialect,
    schema: &str,
    opts: &TranslateOptions,
) -> Vec<String> {
    let rendered = render(&script.sql, &[("cdm_database_schema", schema)])
        .unwrap_or_else(|e| panic!("{}: render: {e}", script.name));
    let translated = translate(&rendered, target, opts)
        .unwrap_or_else(|e| panic!("{}: translate: {e}", script.name));
    split_sql(&translated)
        .into_iter()
        .map(|s| s.trim().to_string())
        .collect()
}

/// Normalise one cell (see module docs).
pub fn normalise_cell(cell: Option<&str>) -> String {
    let Some(s) = cell else {
        return NULL_MARKER.to_string();
    };
    if let Some(date) = s.strip_suffix(" 00:00:00") {
        if looks_like_date(date) {
            return date.to_string();
        }
    }
    if let Some((int, frac)) = s.split_once('.') {
        let int_ok = int
            .trim_start_matches('-')
            .chars()
            .all(|c| c.is_ascii_digit())
            && !int.trim_start_matches('-').is_empty();
        if int_ok && !frac.is_empty() && frac.chars().all(|c| c == '0') {
            return int.to_string();
        }
    }
    s.to_string()
}

fn looks_like_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

/// Compare an actual result set (header + rows, raw cells) with the script's expected CSV.
pub fn assert_result(script: &Script, target: &str, actual: Vec<Vec<Option<String>>>) {
    let normalised: Vec<Vec<String>> = actual
        .iter()
        .enumerate()
        .map(|(i, row)| {
            row.iter()
                .map(|c| {
                    let v = normalise_cell(c.as_deref());
                    if i == 0 {
                        v.to_lowercase()
                    } else {
                        v
                    }
                })
                .collect()
        })
        .collect();
    assert_eq!(
        normalised, script.expected,
        "{} on {target}: result set differs from {}.expected.csv",
        script.name, script.name
    );
}
