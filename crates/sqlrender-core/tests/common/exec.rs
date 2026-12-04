#![allow(dead_code)]
//! Shared helpers for the real-database execution tests (`exec_duckdb`, `exec_postgres`,
//! `exec_sqlite`).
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

/// Render with `cdm_database_schema`, translate, split into single statements (no trailing `;`).
pub fn prepare(script: &Script, target: TargetDialect, schema: &str) -> Vec<String> {
    let rendered = render(&script.sql, &[("cdm_database_schema", schema)])
        .unwrap_or_else(|e| panic!("{}: render: {e}", script.name));
    let translated = translate(&rendered, target, &TranslateOptions::default())
        .unwrap_or_else(|e| panic!("{}: translate: {e}", script.name));
    split_sql(&translated)
        .into_iter()
        .map(|s| s.trim().trim_end_matches(';').trim().to_string())
        .filter(|s| !s.is_empty())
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
