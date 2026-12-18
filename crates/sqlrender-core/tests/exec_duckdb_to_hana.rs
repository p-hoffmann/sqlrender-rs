//! DuckDB → HANA translations checked by value: each probe of
//! `fixtures/duckdb_to_hana/probes.jsonl` runs on DuckDB (the truth) and, translated by
//! [`translate_duckdb_to_hana`], on HANA Express, both seeded from
//! `fixtures/duckdb_to_hana/seed.sql`. The results must be equal: the same number of columns and
//! the same rows (as a multiset, or in order when the probe's `ORDER BY` determines it), each
//! HANA value normalised to the DuckDB type of its column.
//!
//! A probe says `"expect": "agrees"` (translated, and equal) or `"unsupported"` (the translation
//! is [`TranslateError::Unsupported`]). A probe tagged `"needs": "task2"` uses a construct whose
//! mapping is not there yet: while it is Unsupported it is reported as pending, not failed.
//!
//! On DuckDB the tables are in schema `probe` of an in-memory database attached as `h`, and
//! probes name them `h.probe.<table>`, as a DuckDB session names the tables of an attached HANA
//! database. On HANA they are in schema `PROBE`; the [`HanaCatalog`] is read from
//! `SYS.TABLE_COLUMNS`.
//!
//! `probes_on_duckdb` needs no HANA (it checks every probe runs on DuckDB and that the expected
//! translations happen, with a catalog derived from DuckDB's). `probes_agree_on_hana_express`
//! needs `HANA_TEST_URL` (an `hdbsql://` or `hdbsqls://` URL) and runs in the `db-exec`
//! workflow. With `DUCKDB_TO_HANA_SUMMARY` set, the outcome table is appended to that file.

use duckdb::types::{TimeUnit, Value};
use hdbconnect::HdbValue;
use serde::Deserialize;
use sqlrender_core::{
    translate_duckdb_to_hana, HanaCatalog, HanaColumn, HanaTable, PushdownSql, TranslateError,
};
use std::fmt::Write as _;
use std::path::PathBuf;

/// The DuckDB catalog alias the probes use, and the HANA schema of the seeded tables.
const ALIAS: &str = "h";
const HANA_SCHEMA: &str = "PROBE";
/// The tag of probes whose mapping comes with Task 2.
const PENDING_TAG: &str = "task2";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Probe {
    id: String,
    sql: String,
    expect: Expect,
    /// The probe's `ORDER BY` determines the order of every row: compare row sequences.
    #[serde(default)]
    ordered: bool,
    #[serde(default)]
    needs: Option<String>,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Expect {
    Agrees,
    Unsupported,
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/duckdb_to_hana")
        .join(name)
}

fn probes() -> Vec<Probe> {
    let path = fixture("probes.jsonl");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let probes: Vec<Probe> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .map(|(i, l)| {
            serde_json::from_str(l).unwrap_or_else(|e| panic!("probes.jsonl line {}: {e}", i + 1))
        })
        .collect();
    let mut ids: Vec<&str> = probes.iter().map(|p| p.id.as_str()).collect();
    ids.sort_unstable();
    for pair in ids.windows(2) {
        assert_ne!(pair[0], pair[1], "probe id used twice");
    }
    for p in &probes {
        if let Some(tag) = &p.needs {
            assert_eq!(tag, PENDING_TAG, "{}: unknown `needs`", p.id);
            assert_eq!(
                p.expect,
                Expect::Agrees,
                "{}: `needs` on an unsupported probe",
                p.id
            );
        }
    }
    probes
}

/// The seed's statements: `--` comment lines dropped, split at `;`.
fn seed_statements() -> Vec<String> {
    let path = fixture("seed.sql");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let code: String = text
        .lines()
        .filter(|l| !l.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n");
    code.split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Catalog

/// The seeded HANA tables, found ignoring case as DuckDB names them.
struct Catalog {
    tables: Vec<HanaTable>,
}

impl HanaCatalog for Catalog {
    fn schema(&self, name: &str) -> Option<String> {
        name.eq_ignore_ascii_case(HANA_SCHEMA)
            .then(|| HANA_SCHEMA.to_string())
    }

    fn table(&self, schema: &str, name: &str) -> Option<HanaTable> {
        if schema != HANA_SCHEMA {
            return None;
        }
        let mut found = self
            .tables
            .iter()
            .filter(|t| t.name.eq_ignore_ascii_case(name));
        match (found.next(), found.next()) {
            (Some(t), None) => Some(t.clone()),
            _ => None,
        }
    }
}

impl Catalog {
    /// From `(table, column, DATA_TYPE_NAME)` rows in table and column order.
    fn from_rows(rows: Vec<(String, String, String)>) -> Self {
        let mut tables: Vec<HanaTable> = Vec::new();
        for (table, name, data_type) in rows {
            if tables.last().is_none_or(|t| t.name != table) {
                tables.push(HanaTable {
                    name: table,
                    columns: Vec::new(),
                });
            }
            let t = tables.last_mut().expect("pushed above");
            t.columns.push(HanaColumn { name, data_type });
        }
        Catalog { tables }
    }

    /// HANA's own catalog of the seeded schema.
    fn from_hana(hana: &hdbconnect::Connection) -> Self {
        let rs = hana
            .query(format!(
                "SELECT TABLE_NAME, COLUMN_NAME, DATA_TYPE_NAME FROM SYS.TABLE_COLUMNS \
                 WHERE SCHEMA_NAME = '{HANA_SCHEMA}' ORDER BY TABLE_NAME, POSITION"
            ))
            .unwrap_or_else(|e| panic!("SYS.TABLE_COLUMNS: {e}"));
        let rows: Vec<(String, String, String)> = rs
            .into_iter()
            .map(|row| {
                row.and_then(|r| r.try_into())
                    .unwrap_or_else(|e| panic!("SYS.TABLE_COLUMNS row: {e}"))
            })
            .collect();
        Self::from_rows(rows)
    }

    /// What HANA's catalog would be after the seed, derived from DuckDB's: unquoted (lower
    /// case) names in upper case, DuckDB types as HANA names them. For the test without HANA.
    fn like_hana(duck: &duckdb::Connection) -> Self {
        let mut stmt = duck
            .prepare(
                "SELECT table_name, column_name, data_type FROM information_schema.columns \
                 WHERE table_catalog = 'h' AND table_schema = 'probe' \
                 ORDER BY table_name, ordinal_position",
            )
            .unwrap();
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .unwrap()
            .map(|r| r.unwrap())
            .map(|(table, column, data_type)| {
                let spelled = |n: String| {
                    if n == n.to_lowercase() {
                        n.to_uppercase()
                    } else {
                        n
                    }
                };
                let data_type = match data_type.as_str() {
                    "VARCHAR" => "NVARCHAR".to_string(),
                    t if t.starts_with("DECIMAL") => "DECIMAL".to_string(),
                    t => t.to_string(),
                };
                (spelled(table), spelled(column), data_type)
            })
            .collect();
        Self::from_rows(rows)
    }
}

// ---------------------------------------------------------------------------------------------
// Engines

/// An in-memory DuckDB database with the seed in `h.probe`.
fn duckdb_seeded() -> duckdb::Connection {
    let conn = duckdb::Connection::open_in_memory().unwrap();
    conn.execute_batch("ATTACH ':memory:' AS h; CREATE SCHEMA h.probe; USE h.probe;")
        .unwrap();
    for s in seed_statements() {
        conn.execute_batch(&s)
            .unwrap_or_else(|e| panic!("DuckDB seed: {e}\n{s}"));
    }
    conn
}

/// The HANA database of `HANA_TEST_URL` with the seed in a new schema `PROBE`. The URL is never
/// printed (it holds the password).
fn hana_seeded() -> hdbconnect::Connection {
    let url = std::env::var("HANA_TEST_URL").expect("HANA_TEST_URL must be set");
    // ring and aws-lc-rs are both enabled in this test binary, so rustls cannot pick one itself.
    // Deprecated for lacking post-quantum key exchange, which a CI test against HANA Express does
    // not need; ring is the provider hdbconnect is built for.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let conn = hdbconnect::Connection::new(url.as_str())
        .unwrap_or_else(|e| panic!("connect to HANA_TEST_URL: {e}"));
    // A schema left by an earlier run.
    let _ = conn.statement(format!("DROP SCHEMA {HANA_SCHEMA} CASCADE"));
    for s in [
        format!("CREATE SCHEMA {HANA_SCHEMA}"),
        format!("SET SCHEMA {HANA_SCHEMA}"),
    ]
    .into_iter()
    .chain(seed_statements())
    {
        conn.statement(&s)
            .unwrap_or_else(|e| panic!("HANA seed: {e}\n{s}"));
    }
    conn
}

/// Rows of a result, and its number of columns.
type Rows<T> = (usize, Vec<Vec<T>>);

fn duckdb_rows(conn: &duckdb::Connection, sql: &str) -> Result<Rows<Value>, String> {
    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
    let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let n = row.as_ref().column_count();
        out.push(
            (0..n)
                .map(|i| row.get::<_, Value>(i))
                .collect::<duckdb::Result<Vec<_>>>()
                .map_err(|e| e.to_string())?,
        );
    }
    drop(rows);
    Ok((stmt.column_count(), out))
}

fn hana_rows(conn: &hdbconnect::Connection, sql: &str) -> Result<Rows<HdbValue<'static>>, String> {
    let rs = conn.query(sql).map_err(|e| e.to_string())?;
    let columns = rs.metadata().len();
    let mut out: Vec<Vec<HdbValue<'static>>> = Vec::new();
    for row in rs {
        out.push(row.map_err(|e| e.to_string())?.collect());
    }
    Ok((columns, out))
}

// ---------------------------------------------------------------------------------------------
// Values

/// What a DuckDB column holds, which HANA's value is normalised to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Bool,
    /// Integers and decimals: compared as exact decimal numbers.
    Exact,
    /// `FLOAT`, `DOUBLE`: compared to 13 significant digits.
    Approx,
    Text,
    Date,
    Timestamp,
    Other,
}

/// A normalised value. `Other` keeps what has no normal form here, which then compares unequal.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Cell {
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

/// A decimal number's digits in one form: no sign for zero, no leading zeros before the
/// point, no trailing zeros after it, no point without a fraction.
fn exact(s: &str) -> String {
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

fn approx(x: f64) -> String {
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

fn date(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Microseconds since 1970 as `YYYY-MM-DD hh:mm:ss.ffffff`.
fn timestamp(micros: i64) -> String {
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

/// A DuckDB value, normalised, and its kind (None for NULL).
fn duck_cell(v: &Value) -> (Option<Kind>, Cell) {
    let (kind, cell) = match v {
        Value::Null => return (None, Cell::Null),
        Value::Boolean(b) => (Kind::Bool, Cell::Bool(*b)),
        Value::TinyInt(n) => (Kind::Exact, Cell::Exact(n.to_string())),
        Value::SmallInt(n) => (Kind::Exact, Cell::Exact(n.to_string())),
        Value::Int(n) => (Kind::Exact, Cell::Exact(n.to_string())),
        Value::BigInt(n) => (Kind::Exact, Cell::Exact(n.to_string())),
        Value::HugeInt(n) => (Kind::Exact, Cell::Exact(n.to_string())),
        Value::UTinyInt(n) => (Kind::Exact, Cell::Exact(n.to_string())),
        Value::USmallInt(n) => (Kind::Exact, Cell::Exact(n.to_string())),
        Value::UInt(n) => (Kind::Exact, Cell::Exact(n.to_string())),
        Value::UBigInt(n) => (Kind::Exact, Cell::Exact(n.to_string())),
        Value::Decimal(d) => (Kind::Exact, Cell::Exact(exact(&d.to_string()))),
        Value::Float(x) => (Kind::Approx, Cell::Approx(approx(f64::from(*x)))),
        Value::Double(x) => (Kind::Approx, Cell::Approx(approx(*x))),
        Value::Text(s) => (Kind::Text, Cell::Text(s.clone())),
        Value::Date32(days) => (Kind::Date, Cell::Date(date(i64::from(*days)))),
        Value::Timestamp(unit, t) => {
            let micros = match unit {
                TimeUnit::Second => t * 1_000_000,
                TimeUnit::Millisecond => t * 1_000,
                TimeUnit::Microsecond => *t,
                TimeUnit::Nanosecond => t.div_euclid(1_000),
            };
            (Kind::Timestamp, Cell::Timestamp(timestamp(micros)))
        }
        other => (Kind::Other, Cell::Other(format!("duckdb {other:?}"))),
    };
    (Some(kind), cell)
}

/// HANA's `YYYY-MM-DDThh:mm:ss[.fffffff]` as a [`timestamp`]: six fractional digits when the
/// seventh is zero (DuckDB has microseconds), else all seven (unequal on purpose).
fn hana_timestamp(s: &str) -> String {
    let s = s.replacen('T', " ", 1);
    match s.split_once('.') {
        None => format!("{s}.000000"),
        Some((head, frac)) if frac.len() == 7 && frac.ends_with('0') => {
            format!("{head}.{}", &frac[..6])
        }
        Some(_) => s,
    }
}

/// A HANA value normalised to the kind of its DuckDB column.
fn hana_cell(v: &HdbValue<'static>, kind: Option<Kind>) -> Cell {
    use HdbValue as H;
    if matches!(v, H::NULL) {
        return Cell::Null;
    }
    let other = || Cell::Other(format!("hana {v:?}"));
    let number = || -> Option<String> {
        Some(match v {
            H::TINYINT(n) => n.to_string(),
            H::SMALLINT(n) => n.to_string(),
            H::INT(n) => n.to_string(),
            H::BIGINT(n) => n.to_string(),
            H::DECIMAL(d) => d.to_plain_string(),
            H::DOUBLE(x) => x.to_string(),
            H::REAL(x) => f64::from(*x).to_string(),
            _ => return None,
        })
    };
    match kind {
        Some(Kind::Exact) => number().map_or_else(other, |n| Cell::Exact(exact(&n))),
        Some(Kind::Approx) => match v {
            H::DOUBLE(x) => Cell::Approx(approx(*x)),
            H::REAL(x) => Cell::Approx(approx(f64::from(*x))),
            _ => number()
                .and_then(|n| n.parse::<f64>().ok())
                .map_or_else(other, |x| Cell::Approx(approx(x))),
        },
        Some(Kind::Bool) => match v {
            H::BOOLEAN(b) => Cell::Bool(*b),
            H::TINYINT(n @ (0 | 1)) => Cell::Bool(*n == 1),
            _ => other(),
        },
        Some(Kind::Text) => match v {
            H::STRING(s) => Cell::Text(s.clone()),
            _ => other(),
        },
        Some(Kind::Date) => match v {
            H::DAYDATE(d) => Cell::Date(d.to_string()),
            H::LONGDATE(_) | H::SECONDDATE(_) => {
                let ts = hana_timestamp(&v.to_string());
                match ts.strip_suffix(" 00:00:00.000000") {
                    Some(day) => Cell::Date(day.to_string()),
                    None => other(),
                }
            }
            _ => other(),
        },
        Some(Kind::Timestamp) => match v {
            H::LONGDATE(_) | H::SECONDDATE(_) => Cell::Timestamp(hana_timestamp(&v.to_string())),
            H::DAYDATE(d) => Cell::Timestamp(format!("{d} 00:00:00.000000")),
            _ => other(),
        },
        Some(Kind::Other) | None => other(),
    }
}

// ---------------------------------------------------------------------------------------------
// Probes

#[derive(Debug)]
enum Outcome {
    /// Translated and equal on both engines (or, without HANA, translated as expected).
    Agrees,
    /// Unsupported, as the probe expects.
    Unsupported,
    /// Unsupported, waiting for the tagged mapping.
    Pending(String),
    Failed(String),
}

fn translate(probe: &Probe, catalog: &Catalog) -> Result<PushdownSql, TranslateError> {
    translate_duckdb_to_hana(&probe.sql, ALIAS, None, catalog)
}

/// The probe's translation, or its outcome when there is nothing to run.
fn translation(probe: &Probe, catalog: &Catalog) -> Result<PushdownSql, Outcome> {
    match (probe.expect, translate(probe, catalog)) {
        (Expect::Unsupported, Err(TranslateError::Unsupported { .. })) => Err(Outcome::Unsupported),
        (Expect::Unsupported, other) => Err(Outcome::Failed(format!(
            "expected Unsupported, got {other:?}"
        ))),
        (Expect::Agrees, Err(TranslateError::Unsupported { construct, .. }))
            if probe.needs.is_some() =>
        {
            Err(Outcome::Pending(format!("Unsupported: {construct}")))
        }
        (Expect::Agrees, Err(e)) => Err(Outcome::Failed(format!("not translated: {e:?}"))),
        (Expect::Agrees, Ok(pushdown)) => Ok(pushdown),
    }
}

/// Without HANA: every `agrees` probe runs on DuckDB, every `unsupported` one is Unsupported,
/// and every untagged `agrees` one translates to as many columns as DuckDB returns.
fn check_on_duckdb(probe: &Probe, duck: &duckdb::Connection, catalog: &Catalog) -> Outcome {
    let duck_result = (probe.expect == Expect::Agrees).then(|| duckdb_rows(duck, &probe.sql));
    let pushdown = match translation(probe, catalog) {
        Ok(p) => p,
        Err(outcome) => {
            if let Some(Err(e)) = duck_result {
                return Outcome::Failed(format!("DuckDB: {e}"));
            }
            return outcome;
        }
    };
    match duck_result {
        Some(Ok((columns, _))) if columns == pushdown.columns => Outcome::Agrees,
        Some(Ok((columns, _))) => Outcome::Failed(format!(
            "DuckDB returns {columns} columns, the translation {}",
            pushdown.columns
        )),
        Some(Err(e)) => Outcome::Failed(format!("DuckDB: {e}")),
        None => unreachable!("only agrees probes are translated"),
    }
}

fn show(rows: &[Vec<Cell>]) -> String {
    const MAX: usize = 12;
    let mut out = String::new();
    for row in rows.iter().take(MAX) {
        let cells: Vec<String> = row.iter().map(Cell::to_string).collect();
        let _ = writeln!(out, "      ({})", cells.join(", "));
    }
    if rows.len() > MAX {
        let _ = writeln!(out, "      … {} more", rows.len() - MAX);
    }
    if rows.is_empty() {
        out.push_str("      (no rows)\n");
    }
    out
}

fn check_on_hana(
    probe: &Probe,
    duck: &duckdb::Connection,
    hana: &hdbconnect::Connection,
    catalog: &Catalog,
) -> Outcome {
    let pushdown = match translation(probe, catalog) {
        Ok(p) => p,
        Err(outcome) => return outcome,
    };
    let (duck_columns, duck_rows) = match duckdb_rows(duck, &probe.sql) {
        Ok(r) => r,
        Err(e) => return Outcome::Failed(format!("DuckDB: {e}")),
    };
    let (hana_columns, hana_rows) = match hana_rows(hana, &pushdown.sql) {
        Ok(r) => r,
        Err(e) => {
            return Outcome::Failed(format!("HANA: {e}\n    HANA SQL: {}", pushdown.sql));
        }
    };
    if duck_columns != hana_columns || duck_columns != pushdown.columns {
        return Outcome::Failed(format!(
            "columns: DuckDB {duck_columns}, HANA {hana_columns}, translation {}\n    HANA SQL: {}",
            pushdown.columns, pushdown.sql
        ));
    }
    let mut kinds: Vec<Option<Kind>> = vec![None; duck_columns];
    let mut duck_cells: Vec<Vec<Cell>> = duck_rows
        .iter()
        .map(|row| {
            row.iter()
                .enumerate()
                .map(|(i, v)| {
                    let (kind, cell) = duck_cell(v);
                    if kinds[i].is_none() {
                        kinds[i] = kind;
                    }
                    cell
                })
                .collect()
        })
        .collect();
    let mut hana_cells: Vec<Vec<Cell>> = hana_rows
        .iter()
        .map(|row| {
            row.iter()
                .zip(&kinds)
                .map(|(v, kind)| hana_cell(v, *kind))
                .collect()
        })
        .collect();
    if !probe.ordered {
        duck_cells.sort();
        hana_cells.sort();
    }
    if duck_cells == hana_cells {
        Outcome::Agrees
    } else {
        Outcome::Failed(format!(
            "rows differ{}\n    HANA SQL: {}\n    DuckDB:\n{}    HANA:\n{}",
            if probe.ordered { " (in order)" } else { "" },
            pushdown.sql,
            show(&duck_cells),
            show(&hana_cells)
        ))
    }
}

/// Prints every outcome (and appends a table to `DUCKDB_TO_HANA_SUMMARY`), then fails on any
/// failed probe.
fn report(title: &str, outcomes: &[(&Probe, Outcome)]) {
    let count = |f: fn(&Outcome) -> bool| outcomes.iter().filter(|(_, o)| f(o)).count();
    let agrees = count(|o| matches!(o, Outcome::Agrees));
    let unsupported = count(|o| matches!(o, Outcome::Unsupported));
    let pending = count(|o| matches!(o, Outcome::Pending(_)));
    let failed = count(|o| matches!(o, Outcome::Failed(_)));
    let headline = format!(
        "{title}: {} probes, {agrees} agree, {unsupported} unsupported as expected, \
         {pending} pending (Task 2), {failed} failed",
        outcomes.len()
    );
    let mut text = format!("{headline}\n");
    let mut summary = format!("## {headline}\n\n| probe | outcome |\n|---|---|\n");
    for (probe, outcome) in outcomes {
        let (word, detail) = match outcome {
            Outcome::Agrees if probe.needs.is_some() => {
                ("agrees", "translated and equal: remove its `needs` tag")
            }
            Outcome::Agrees => ("agrees", ""),
            Outcome::Unsupported => ("unsupported", ""),
            Outcome::Pending(why) => ("pending", why.as_str()),
            Outcome::Failed(why) => ("FAILED", why.as_str()),
        };
        let _ = writeln!(text, "  {word:<11} {}  {detail}", probe.id);
        let first = detail.lines().next().unwrap_or("").replace('|', "\\|");
        let _ = writeln!(summary, "| `{}` | {word} {first} |", probe.id);
    }
    println!("{text}");
    if let Ok(path) = std::env::var("DUCKDB_TO_HANA_SUMMARY") {
        use std::io::Write as _;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap_or_else(|e| panic!("{path}: {e}"));
        f.write_all(summary.as_bytes()).unwrap();
        f.write_all(b"\n").unwrap();
    }
    assert_eq!(failed, 0, "{headline}");
}

#[test]
fn probes_on_duckdb() {
    let duck = duckdb_seeded();
    let catalog = Catalog::like_hana(&duck);
    let probes = probes();
    let outcomes: Vec<(&Probe, Outcome)> = probes
        .iter()
        .map(|p| (p, check_on_duckdb(p, &duck, &catalog)))
        .collect();
    report("DuckDB → HANA probes, DuckDB only", &outcomes);
}

#[test]
#[ignore = "needs HANA_TEST_URL; run with --include-ignored"]
fn probes_agree_on_hana_express() {
    let duck = duckdb_seeded();
    let hana = hana_seeded();
    let catalog = Catalog::from_hana(&hana);
    assert!(
        !catalog.tables.is_empty(),
        "no seeded tables in SYS.TABLE_COLUMNS"
    );
    let probes = probes();
    let outcomes: Vec<(&Probe, Outcome)> = probes
        .iter()
        .map(|p| (p, check_on_hana(p, &duck, &hana, &catalog)))
        .collect();
    report("DuckDB → HANA probes on HANA Express", &outcomes);
}

#[test]
fn normal_forms() {
    assert_eq!(exact("1.50"), "1.5");
    assert_eq!(exact("-0.00"), "0");
    assert_eq!(exact("007"), "7");
    assert_eq!(exact("-2.250"), "-2.25");
    assert_eq!(exact("10"), "10");
    assert_eq!(approx(0.1), approx(0.1000000000000001));
    assert_eq!(approx(-0.0), "0");
    assert_eq!(timestamp(0), "1970-01-01 00:00:00.000000");
    assert_eq!(timestamp(-1), "1969-12-31 23:59:59.999999");
    assert_eq!(
        hana_timestamp("2020-02-29T23:59:59.9999990"),
        "2020-02-29 23:59:59.999999"
    );
    assert_eq!(
        hana_timestamp("2020-02-29T23:59:59.9999991"),
        "2020-02-29 23:59:59.9999991"
    );
    assert_eq!(
        hana_timestamp("2020-01-01T10:30:00"),
        "2020-01-01 10:30:00.000000"
    );
}
