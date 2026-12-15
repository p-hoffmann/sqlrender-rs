//! Step 3 of the corpus gate (Task 6) with HANA's own rows (Task 6b): every corpus statement
//! HANA ran is translated for PostgreSQL and DuckDB, run over the Eunomia GiBleed CDM with the
//! schema HANA had (tools/hana/eunomia_setup.py) and the fixed parameter values of
//! `fixtures/hana/expected_rows/_meta.json`, and compared with the rows HANA returned
//! (`fixtures/hana/README.md`):
//!
//! - no ORDER BY on the outermost query, or one with ties: rows compared as multisets;
//!   otherwise as sequences;
//! - DOUBLE, REAL and DECIMAL columns to 10 significant digits; integer columns by value
//!   (`5` equals `5.0`); every other value as text (a timestamp's fraction without trailing
//!   zeros); no date or timestamp normalisation;
//! - INSERT and UPSERT by the number of rows they change. Each statement runs in a transaction
//!   that is rolled back, as on HANA, except INSERTs into the plugin patient table: HANA kept
//!   those rows after the rollback (a local temporary table), and later statements saw them.
//!
//! A difference fails the test unless `fixtures/hana/accepted_differences.toml` lists it with a
//! reason (`bug = true` where the translation is wrong). A statement that does not translate is
//! only counted here, not failed: `corpus_translates` (tests/hana_corpus.rs, a ratchet over
//! `known_unsupported.toml`) fails for it. The summary goes to
//! `HANA_EUNOMIA_SUMMARY` (Markdown, appended), each result to `HANA_EUNOMIA_OUT/<target>.jsonl`.
//!
//! Needs `PG_URL` (a database loaded with `<setup>/postgresql.sql`) and `EUNOMIA_SETUP` (the
//! directory with `duckdb.sql`); run with `--include-ignored` (db-exec workflow).

mod common;
use common::hana_corpus::{constructs, expected, hana_dir, load, meta, translate_row, Row};
use duckdb::types::{TimeUnit, Value};
use postgres::{Client, NoTls, SimpleQueryMessage};
use serde_json::{json, Value as Json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::PathBuf;

const TARGETS: [&str; 2] = ["postgresql", "duckdb"];

/// The plugin queries read the patient list from this temporary table; HANA had the person
/// rows of the 10 smallest person ids in it (`plugin_table_patients` in `_meta.json`).
const PLUGIN_TABLE: &str = "\"#MRI_PLUGIN_abc123\"";
const PLUGIN_ROWS: &str = "SELECT * FROM cdm.\"person\" WHERE \"PERSON_ID\" IN \
     (SELECT \"PERSON_ID\" FROM eunomia.\"PERSON\" ORDER BY \"PERSON_ID\" LIMIT 10)";

/// Eunomia tables that must not be empty after the load.
const REQUIRED_TABLES: [&str; 5] = [
    "PERSON",
    "OBSERVATION_PERIOD",
    "CONDITION_OCCURRENCE",
    "DRUG_EXPOSURE",
    "CONCEPT",
];

/// The constructs (`hana_corpus::CONSTRUCTS`) checked against HANA's rows: each is in at least
/// one statement with a non-empty HANA result that matches on both targets. Every other Task
/// 4/5 construct relies on the values in `common::hana` (from HANA's reference manual).
const HANA_ROW_CHECKED: &[&str] = &[
    "CAST AS INT",
    "CURRENT_DATE",
    "CURRENT_USER",
    "DAYS_BETWEEN",
    "DUMMY",
    "IFNULL",
    "LIKE_REGEXPR",
    "LIMIT",
    "MEDIAN",
    "TO_DATE",
    "TO_DECIMAL",
    "TO_DOUBLE",
    "TO_NVARCHAR",
    "UPSERT",
    "YEAR",
];

enum Output {
    Rows(Vec<Vec<Option<String>>>),
    Affected(u64),
}

trait Engine {
    /// Runs `sql` in a transaction that is rolled back, or committed if `keep`.
    fn run(&mut self, sql: &str, dml: bool, keep: bool) -> Result<Output, String>;
}

struct Pg(Client);

impl Pg {
    fn connect() -> Pg {
        let url = std::env::var("PG_URL").expect("PG_URL must be set");
        let mut client = Client::connect(&url, NoTls).expect("connect to PG_URL");
        client
            .batch_execute(&format!(
                "SET search_path = cdm, public; SET statement_timeout = '300s'; \
                 CREATE TEMP TABLE {PLUGIN_TABLE} AS SELECT * FROM cdm.\"person\" WITH NO DATA; \
                 INSERT INTO {PLUGIN_TABLE} {PLUGIN_ROWS}"
            ))
            .expect("PostgreSQL session setup");
        Pg(client)
    }
}

impl Engine for Pg {
    fn run(&mut self, sql: &str, dml: bool, keep: bool) -> Result<Output, String> {
        self.0.batch_execute("BEGIN").map_err(|e| e.to_string())?;
        let result = self.0.simple_query(sql);
        let end = if keep && result.is_ok() {
            "COMMIT"
        } else {
            "ROLLBACK"
        };
        let _ = self.0.batch_execute(end);
        let messages = result.map_err(|e| {
            e.as_db_error()
                .map_or_else(|| e.to_string(), |d| d.message().to_string())
        })?;
        let mut rows = Vec::new();
        let mut affected = 0;
        for m in messages {
            match m {
                SimpleQueryMessage::Row(r) => {
                    rows.push((0..r.len()).map(|i| r.get(i).map(str::to_string)).collect())
                }
                SimpleQueryMessage::CommandComplete(n) => affected = n,
                _ => {}
            }
        }
        Ok(if dml {
            Output::Affected(affected)
        } else {
            Output::Rows(rows)
        })
    }
}

struct Duck(duckdb::Connection);

impl Duck {
    fn open(setup: &std::path::Path) -> Duck {
        let conn = duckdb::Connection::open_in_memory().unwrap();
        let path = setup.join("duckdb.sql");
        let sql = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
        conn.execute_batch(&sql).expect("DuckDB load");
        conn.execute_batch(&format!(
            "SET search_path = 'cdm'; \
             CREATE TEMP TABLE {PLUGIN_TABLE} AS SELECT * FROM cdm.\"person\" LIMIT 0; \
             INSERT INTO {PLUGIN_TABLE} {PLUGIN_ROWS}"
        ))
        .expect("DuckDB session setup");
        // The bundled DuckDB fails to bind the first `YEAR(...) - n` of a connection
        // ("age(BIGINT, INTEGER)"); later ones bind. One such expression first.
        let _ = conn.execute_batch("SELECT YEAR(CURRENT_DATE) - 1");
        Duck(conn)
    }

    fn query(&self, sql: &str, dml: bool) -> Result<Output, String> {
        if dml {
            return self
                .0
                .execute(sql, [])
                .map(|n| Output::Affected(n as u64))
                .map_err(|e| e.to_string());
        }
        let mut stmt = self.0.prepare(sql).map_err(|e| e.to_string())?;
        let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let n = row.as_ref().column_count();
            let cells = (0..n)
                .map(|i| row.get::<_, Value>(i).map(duck_cell))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            out.push(cells);
        }
        Ok(Output::Rows(out))
    }
}

impl Engine for Duck {
    fn run(&mut self, sql: &str, dml: bool, keep: bool) -> Result<Output, String> {
        self.0
            .execute_batch("BEGIN TRANSACTION")
            .map_err(|e| e.to_string())?;
        let result = self.query(sql, dml);
        let end = if keep && result.is_ok() {
            "COMMIT"
        } else {
            "ROLLBACK"
        };
        let _ = self.0.execute_batch(end);
        result
    }
}

fn duck_cell(v: Value) -> Option<String> {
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
        Value::Date32(days) => date(days as i64),
        Value::Timestamp(unit, t) => {
            let micros = match unit {
                TimeUnit::Second => t * 1_000_000,
                TimeUnit::Millisecond => t * 1_000,
                TimeUnit::Microsecond => t,
                TimeUnit::Nanosecond => t / 1_000,
            };
            let secs = micros.div_euclid(1_000_000);
            let frac = micros.rem_euclid(1_000_000);
            let rem = secs.rem_euclid(86_400);
            let mut s = format!(
                "{} {:02}:{:02}:{:02}",
                date(secs.div_euclid(86_400)),
                rem / 3600,
                rem % 3600 / 60,
                rem % 60
            );
            if frac != 0 {
                s.push_str(&format!(".{frac:06}"));
            }
            s
        }
        other => format!("{other:?}"),
    })
}

/// Days since 1970-01-01 as `YYYY-MM-DD` (Howard Hinnant's algorithm).
fn date(z: i64) -> String {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{m:02}-{d:02}", yoe + era * 400 + i64::from(m <= 2))
}

/// `sql` with each `$n` (outside literals, quoted identifiers and comments) replaced by the
/// fixed value of parameter `n`'s type, as a literal.
fn bind_literals(sql: &str, params: &[String], values: &Json) -> String {
    let literal = |n: usize| -> String {
        let ty = params.get(n.wrapping_sub(1)).map_or("text", String::as_str);
        match ty {
            "integer" | "num" => values["integer"].to_string(),
            "time" => format!("'{}'", values["time"].as_str().unwrap()),
            _ => format!("'{}'", values["text"].as_str().unwrap().replace('\'', "''")),
        }
    };
    let c: Vec<char> = sql.chars().collect();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;
    let word = |ch: char| ch.is_alphanumeric() || ch == '_' || ch == '$';
    while i < c.len() {
        let start = i;
        match c[i] {
            '\'' => {
                let escapes =
                    i > 0 && (c[i - 1] == 'E' || c[i - 1] == 'e') && (i < 2 || !word(c[i - 2]));
                i += 1;
                while i < c.len() {
                    if (escapes && c[i] == '\\') || (c[i] == '\'' && c.get(i + 1) == Some(&'\'')) {
                        i += 2;
                    } else if c[i] == '\'' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
            }
            '"' => {
                i += 1;
                while i < c.len() {
                    if c[i] == '"' && c.get(i + 1) == Some(&'"') {
                        i += 2;
                    } else if c[i] == '"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
            }
            '-' if c.get(i + 1) == Some(&'-') => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
            }
            '/' if c.get(i + 1) == Some(&'*') => {
                i += 2;
                while i < c.len() && !(c[i] == '*' && c.get(i + 1) == Some(&'/')) {
                    i += 1;
                }
                i = (i + 2).min(c.len());
            }
            '$' if (i == 0 || !word(c[i - 1]))
                && c.get(i + 1).is_some_and(|d| d.is_ascii_digit()) =>
            {
                i += 1;
                while i < c.len() && c[i].is_ascii_digit() {
                    i += 1;
                }
                let n: usize = c[start + 1..i].iter().collect::<String>().parse().unwrap();
                out.push_str(&literal(n));
                continue;
            }
            _ => i += 1,
        }
        out.extend(&c[start..i]);
    }
    out
}

/// A NULL as compared: no text value equals it.
const NULL_CELL: &str = "\u{0}NULL";

/// A cell as compared: see the module docs. `ty` is HANA's column type.
fn canonical(cell: Option<&str>, ty: &str) -> String {
    let Some(s) = cell else {
        return NULL_CELL.to_string();
    };
    match ty {
        "DOUBLE" | "REAL" | "DECIMAL" | "SMALLDECIMAL" => match s.parse::<f64>() {
            Ok(0.0) => "0".to_string(),
            Ok(v) => format!("{v:.9e}"),
            Err(_) => s.to_string(),
        },
        "TINYINT" | "SMALLINT" | "INTEGER" | "BIGINT" => match s.parse::<i128>() {
            Ok(v) => v.to_string(),
            Err(_) => match s.parse::<f64>() {
                Ok(v) if v.fract() == 0.0 && v.abs() < 1e18 => (v as i128).to_string(),
                _ => s.to_string(),
            },
        },
        _ => trim_fraction(s),
    }
}

/// `YYYY-MM-DD HH:MM:SS.ffffff` without trailing zeros of the fraction.
fn trim_fraction(s: &str) -> String {
    let b = s.as_bytes();
    if b.len() > 20 && b.len() <= 26 && b[10] == b' ' && b[13] == b':' && b[19] == b'.' {
        let t = s.trim_end_matches('0');
        return t.strip_suffix('.').unwrap_or(t).to_string();
    }
    s.to_string()
}

fn json_cell(v: &Json) -> Option<String> {
    match v {
        Json::Null => None,
        Json::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

/// `sql` with string literals, quoted identifiers and comments replaced by spaces.
fn mask(c: &[char]) -> Vec<char> {
    let mut m = c.to_vec();
    let mut i = 0;
    while i < c.len() {
        let start = i;
        match c[i] {
            q @ ('\'' | '"') => {
                i += 1;
                while i < c.len() {
                    if c[i] == q && c.get(i + 1) == Some(&q) {
                        i += 2;
                    } else if c[i] == q {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
            }
            '-' if c.get(i + 1) == Some(&'-') => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
            }
            '/' if c.get(i + 1) == Some(&'*') => {
                i += 2;
                while i < c.len() && !(c[i] == '*' && c.get(i + 1) == Some(&'/')) {
                    i += 1;
                }
                i = (i + 2).min(c.len());
            }
            _ => {
                i += 1;
                continue;
            }
        }
        for x in &mut m[start..i] {
            *x = ' ';
        }
    }
    m
}

/// The keys of the ORDER BY of the outermost query of HANA `sql` (not one in a subquery, CTE
/// or OVER), as D2E's ground-truth workflow finds them, or `None`.
fn order_keys(sql: &str) -> Option<Vec<String>> {
    let c: Vec<char> = sql.chars().collect();
    let m = mask(&c);
    let mut depth = 0;
    let flat: Vec<char> = m
        .iter()
        .map(|&ch| match ch {
            '(' => {
                depth += 1;
                ' '
            }
            ')' => {
                depth -= 1;
                ' '
            }
            ch if depth == 0 => ch,
            _ => ' ',
        })
        .collect();
    // (start, end, upper-case text) of each word of the top level.
    let mut words: Vec<(usize, usize, String)> = Vec::new();
    let mut i = 0;
    while i < flat.len() {
        if flat[i].is_alphanumeric() || flat[i] == '_' {
            let s = i;
            while i < flat.len() && (flat[i].is_alphanumeric() || flat[i] == '_') {
                i += 1;
            }
            words.push((s, i, flat[s..i].iter().collect::<String>().to_uppercase()));
        } else {
            i += 1;
        }
    }
    let at = words
        .windows(2)
        .rposition(|w| w[0].2 == "ORDER" && w[1].2 == "BY")?;
    let body = words[at + 1].1;
    let mut end = c.len();
    for (k, w) in words.iter().enumerate().skip(at + 2) {
        let hint = w.2 == "WITH" && words.get(k + 1).is_some_and(|n| n.2 == "HINT");
        if matches!(w.2.as_str(), "LIMIT" | "OFFSET" | "FOR") || hint {
            end = w.0;
            break;
        }
    }
    if let Some(semi) = (body..end).find(|&i| flat[i] == ';') {
        end = semi;
    }
    let mut keys = Vec::new();
    let mut cur = String::new();
    let mut d = 0;
    for (&mk, &ch) in m[body..end].iter().zip(&c[body..end]) {
        match mk {
            '(' => d += 1,
            ')' => d -= 1,
            _ => {}
        }
        if mk == ',' && d == 0 {
            keys.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    keys.push(cur);
    Some(
        keys.iter()
            .map(String::as_str)
            .map(strip_direction)
            .collect(),
    )
}

/// An ORDER BY key without `ASC`/`DESC` and `NULLS FIRST`/`NULLS LAST`.
fn strip_direction(key: &str) -> String {
    let mut words: Vec<String> = key.split_whitespace().map(str::to_string).collect();
    loop {
        let upper: Vec<String> = words.iter().map(|w| w.to_ascii_uppercase()).collect();
        let n = upper.len();
        if n >= 3 && upper[n - 2] == "NULLS" && (upper[n - 1] == "FIRST" || upper[n - 1] == "LAST")
        {
            words.truncate(n - 2);
        } else if n >= 2 && (upper[n - 1] == "ASC" || upper[n - 1] == "DESC") {
            words.truncate(n - 1);
        } else {
            return words.join(" ");
        }
    }
}

/// The output column an ORDER BY key sorts on: a position, or a (qualified) column name that
/// names exactly one output column (unquoted names in upper case, as HANA reads them).
fn key_column(key: &str, names: &[&str]) -> Option<usize> {
    if !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit()) {
        let i: usize = key.parse().ok()?;
        return i.checked_sub(1).filter(|&j| j < names.len());
    }
    let ident = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
    let (prefix, name) = if let Some(inner) = key.strip_suffix('"') {
        let open = inner.rfind('"')?;
        (&inner[..open], inner[open + 1..].to_string())
    } else {
        let (prefix, last) = key.rsplit_once('.').map_or(("", key), |(p, l)| (p, l));
        if !ident(last) {
            return None;
        }
        (
            if prefix.is_empty() {
                ""
            } else {
                &key[..prefix.len() + 1]
            },
            last.to_uppercase(),
        )
    };
    // The qualifier: nothing, or names (plain or quoted) each followed by a dot.
    if !prefix.is_empty() {
        let q = prefix.strip_suffix('.')?;
        if !q
            .split('.')
            .all(|p| ident(p) || (p.len() > 2 && p.starts_with('"') && p.ends_with('"')))
        {
            return None;
        }
    }
    let hits: Vec<usize> = (0..names.len()).filter(|&i| names[i] == name).collect();
    match hits[..] {
        [one] => Some(one),
        _ => None,
    }
}

/// How a result was compared.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Mode {
    /// INSERT or UPSERT: rows changed.
    Changed,
    /// No ORDER BY: as multisets.
    Multiset,
    /// ORDER BY without ties: as sequences.
    Sequence,
    /// ORDER BY with ties: runs of equal sort keys in sequence, each run as a multiset.
    Runs,
    /// ORDER BY with ties on a key that is not an output column: as multisets.
    TiesUnmapped,
}

/// How `out` is compared with HANA's result `exp` for HANA statement `hana_sql`, and why it
/// differs, if it does.
fn compare(exp: &Json, hana_sql: &str, out: &Output) -> (Mode, Result<(), String>) {
    let rows = match out {
        Output::Affected(n) => {
            return (
                Mode::Changed,
                match exp["affected_rows"].as_u64() {
                    Some(e) if e == *n => Ok(()),
                    e => Err(format!("{n} rows changed, HANA {e:?}")),
                },
            )
        }
        Output::Rows(rows) => rows,
    };
    let columns = exp["columns"].as_array().unwrap();
    let types: Vec<&str> = columns
        .iter()
        .map(|c| c["type"].as_str().unwrap_or(""))
        .collect();
    let names: Vec<&str> = columns
        .iter()
        .map(|c| c["name"].as_str().unwrap_or(""))
        .collect();
    let ordered = exp["ordered"].as_bool() == Some(true);
    let ties = exp["ties"].as_bool() == Some(true);
    let keys: Option<Vec<usize>> = (ordered && ties)
        .then(|| order_keys(hana_sql))
        .flatten()
        .and_then(|keys| keys.iter().map(|k| key_column(k, &names)).collect());
    let mode = match (ordered, ties, &keys) {
        (false, _, _) => Mode::Multiset,
        (true, false, _) => Mode::Sequence,
        (true, true, Some(_)) => Mode::Runs,
        (true, true, None) => Mode::TiesUnmapped,
    };
    let canon = |r: Vec<Option<&str>>| -> Vec<String> {
        r.into_iter()
            .zip(&types)
            .map(|(v, ty)| canonical(v, ty))
            .collect()
    };
    let mut expected: Vec<Vec<String>> = exp["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let cells: Vec<Option<String>> = r.as_array().unwrap().iter().map(json_cell).collect();
            canon(cells.iter().map(|c| c.as_deref()).collect())
        })
        .collect();
    if let Some(r) = rows.iter().find(|r| r.len() != types.len()) {
        return (
            mode,
            Err(format!("{} columns, HANA {}", r.len(), types.len())),
        );
    }
    let mut actual: Vec<Vec<String>> = rows
        .iter()
        .map(|r| canon(r.iter().map(|c| c.as_deref()).collect()))
        .collect();
    if actual.len() != expected.len() {
        return (
            mode,
            Err(format!("{} rows, HANA {}", actual.len(), expected.len())),
        );
    }
    let differ = |label: &str, i: usize, a: &[String], e: &[String]| -> Result<(), String> {
        Err(format!("{label} row {i}: {a:?}, HANA {e:?}"))
    };
    let result = match mode {
        Mode::Sequence => match actual.iter().zip(&expected).position(|(a, e)| a != e) {
            None => Ok(()),
            Some(i) => differ("ordered", i, &actual[i], &expected[i]),
        },
        Mode::Runs => {
            let keys = keys.unwrap();
            let key =
                |r: &[String]| -> Vec<String> { keys.iter().map(|&k| r[k].clone()).collect() };
            match (0..actual.len()).find(|&i| key(&actual[i]) != key(&expected[i])) {
                Some(i) => differ("sort key of", i, &actual[i], &expected[i]),
                None => {
                    let mut start = 0;
                    let mut out = Ok(());
                    for i in 1..=expected.len() {
                        if i == expected.len() || key(&expected[i]) != key(&expected[start]) {
                            actual[start..i].sort();
                            expected[start..i].sort();
                            if let Some(j) = (start..i).find(|&j| actual[j] != expected[j]) {
                                out = differ("tie run", j, &actual[j], &expected[j]);
                                break;
                            }
                            start = i;
                        }
                    }
                    out
                }
            }
        }
        _ => {
            actual.sort();
            expected.sort();
            match actual.iter().zip(&expected).position(|(a, e)| a != e) {
                None => Ok(()),
                Some(i) => differ("sorted", i, &actual[i], &expected[i]),
            }
        }
    };
    (mode, result)
}

#[derive(Clone)]
enum Status {
    Match,
    Differs(String),
    NotTranslated(String),
}

struct Outcome {
    id: String,
    status: Status,
    mode: Option<Mode>,
    legacy: Status,
    sql: Option<String>,
    sample: Vec<Vec<Option<String>>>,
}

/// The INSERTs into the plugin patient table that pick 10 cohort members by `LIMIT 10 OFFSET
/// 10` without ORDER BY: each engine picks other members than HANA did. They are compared by
/// the rows they change and rolled back; the table then gets the members HANA inserted,
/// [`PLUGIN_COHORT_PERSONS`].
const NONDETERMINISTIC_INSERTS: [&str; 2] = ["hana-0091", "hana-0640"];

/// The person ids HANA's hana-0091 inserted into the plugin patient table: the patients of
/// hana-0093 (column `3673451c`) other than the 10 the table started with. `plugin_seed`
/// checks them against the fixture.
const PLUGIN_COHORT_PERSONS: [i64; 10] = [80, 149, 343, 371, 393, 421, 442, 518, 539, 616];

fn plugin_seed_check() {
    let exp = expected("hana-0093");
    let col = exp["columns"]
        .as_array()
        .unwrap()
        .iter()
        .position(|c| c["name"] == "3673451c")
        .expect("hana-0093 has the patient column 3673451c");
    let ids: BTreeSet<i64> = exp["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r[col].as_i64())
        .collect();
    let seeded: BTreeSet<i64> = PLUGIN_COHORT_PERSONS.into_iter().collect();
    assert_eq!(ids.len(), 20, "hana-0093 patients: {ids:?}");
    assert!(seeded.is_subset(&ids), "hana-0093 patients: {ids:?}");
}

/// Legacy D2E output with the schema names of this database.
fn legacy_sql(row: &Row, target: &str) -> String {
    let sql = if target == "postgresql" {
        &row.legacy_postgresql
    } else {
        &row.legacy_duckdb
    };
    sql.replace("cdm_schema", "cdm")
        .replace("vocab_schema", "vocab")
        .replace("results_schema", "results")
}

fn run_target(target: &str, rows: &[Row], setup: &std::path::Path) -> Vec<Outcome> {
    let mut engine: Box<dyn Engine> = match target {
        "postgresql" => Box::new(Pg::connect()),
        _ => Box::new(Duck::open(setup)),
    };
    for table in REQUIRED_TABLES {
        let sql = format!("SELECT COUNT(*) FROM eunomia.\"{table}\"");
        match engine.run(&sql, false, false) {
            Ok(Output::Rows(r)) if r[0][0].as_deref() != Some("0") => {}
            _ => panic!("{target}: Eunomia table {table} is empty or missing"),
        }
    }
    let values = meta()["params"].clone();
    let seed = format!(
        "INSERT INTO {PLUGIN_TABLE} SELECT * FROM cdm.\"person\" WHERE \"PERSON_ID\" IN ({})",
        PLUGIN_COHORT_PERSONS.map(|p| p.to_string()).join(", ")
    );
    let run = |engine: &mut Box<dyn Engine>, sql: &str, exp: &Json, keep: bool| {
        let dml = exp.get("affected_rows").is_some();
        match engine.run(sql, dml, keep) {
            Ok(out) => {
                let sample = match &out {
                    Output::Rows(rows) => rows.iter().take(20).cloned().collect(),
                    Output::Affected(n) => vec![vec![Some(n.to_string())]],
                };
                Ok((out, sample))
            }
            Err(e) => Err(format!("error: {e}")),
        }
    };
    rows.iter()
        .map(|r| {
            let exp = expected(&r.id);
            let plugin_insert = r
                .sql
                .trim_start()
                .to_ascii_uppercase()
                .starts_with(&format!("INSERT INTO {PLUGIN_TABLE}").to_ascii_uppercase());
            let nondeterministic = NONDETERMINISTIC_INSERTS.contains(&r.id.as_str());
            let translated = translate_row(r, target);
            let (status, mode, sql, sample) = match &translated {
                Err(construct) => (
                    Status::NotTranslated(construct.clone()),
                    None,
                    None,
                    Vec::new(),
                ),
                Ok(sql) => {
                    let sql = bind_literals(sql, &r.params, &values);
                    let keep = plugin_insert && !nondeterministic;
                    match run(&mut engine, &sql, &exp, keep) {
                        Ok((out, sample)) => {
                            let (mode, result) = compare(&exp, &r.sql, &out);
                            let status = match result {
                                Ok(()) => Status::Match,
                                Err(why) => Status::Differs(why),
                            };
                            (status, Some(mode), Some(sql), sample)
                        }
                        Err(e) => (Status::Differs(e), None, Some(sql), Vec::new()),
                    }
                }
            };
            let legacy = bind_literals(&legacy_sql(r, target), &r.params, &values);
            let legacy = match run(&mut engine, &legacy, &exp, false) {
                Ok((out, _)) => match compare(&exp, &r.sql, &out).1 {
                    Ok(()) => Status::Match,
                    Err(why) => Status::Differs(why),
                },
                Err(e) => Status::Differs(e),
            };
            if nondeterministic {
                engine
                    .run(&seed, true, true)
                    .unwrap_or_else(|e| panic!("{target}: seed the plugin table: {e}"));
            }
            Outcome {
                id: r.id.clone(),
                status,
                mode,
                legacy,
                sql,
                sample,
            }
        })
        .collect()
}

/// One `[[accepted]]` group of `accepted_differences.toml`.
struct Accepted {
    reason: String,
    bug: bool,
    /// Text the difference must contain (the error or the row count), so a listed statement
    /// that starts to fail for another reason is not accepted.
    error: String,
}

/// `accepted_differences.toml`: `[[accepted]]` groups with `reason`, `bug`, `error`, `targets`
/// and `ids`, per `(id, target)`.
fn accepted() -> BTreeMap<(String, String), std::rc::Rc<Accepted>> {
    let path = hana_dir().join("accepted_differences.toml");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let table: toml::Table = toml::from_str(&text).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let mut out = BTreeMap::new();
    let groups = table.get("accepted").and_then(|g| g.as_array());
    for group in groups.into_iter().flatten() {
        let text = |key: &str| -> String {
            let v = group.get(key).and_then(|r| r.as_str()).unwrap_or_default();
            assert!(!v.trim().is_empty(), "accepted difference without {key}");
            v.to_string()
        };
        let entry = std::rc::Rc::new(Accepted {
            reason: text("reason"),
            bug: group.get("bug").and_then(|b| b.as_bool()).unwrap_or(false),
            error: text("error"),
        });
        let list = |key: &str| -> Vec<String> {
            group
                .get(key)
                .and_then(|v| v.as_array())
                .unwrap_or_else(|| panic!("accepted difference without {key}: {}", entry.reason))
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect()
        };
        for t in list("targets") {
            assert!(TARGETS.contains(&t.as_str()), "unknown target {t}");
            for id in list("ids") {
                let previous = out.insert((id.clone(), t.clone()), entry.clone());
                assert!(previous.is_none(), "{id} on {t} is accepted twice");
            }
        }
    }
    out
}

#[derive(Default)]
struct Counts {
    compared: usize,
    non_empty: usize,
    matched: usize,
    non_empty_matched: usize,
    accepted: usize,
    failed: usize,
}

impl Counts {
    fn add(&mut self, non_empty: bool, state: &str) {
        self.compared += 1;
        self.non_empty += usize::from(non_empty);
        match state {
            "match" => {
                self.matched += 1;
                self.non_empty_matched += usize::from(non_empty);
            }
            "accepted" => self.accepted += 1,
            _ => self.failed += 1,
        }
    }
}

/// An error message as a class: without quoted text, numbers and anything after the first line.
fn error_kind(why: &str) -> String {
    let first = why.lines().next().unwrap_or_default();
    let mut out = String::new();
    let mut quote = None;
    for c in first.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                out.push('…');
            }
            None if c.is_ascii_digit() => {
                if !out.ends_with('N') {
                    out.push('N');
                }
            }
            None => out.push(c),
        }
    }
    out.chars().take(100).collect()
}

#[test]
#[ignore = "needs PG_URL and EUNOMIA_SETUP (tools/hana/eunomia_setup.py); run with --include-ignored"]
fn corpus_runs_on_eunomia() {
    let setup = PathBuf::from(std::env::var("EUNOMIA_SETUP").expect("EUNOMIA_SETUP must be set"));
    plugin_seed_check();
    let rows: Vec<Row> = load()
        .into_iter()
        .filter(|r| expected(&r.id)["status"] == "ok")
        .collect();
    let results: Vec<(&str, Vec<Outcome>)> = std::thread::scope(|scope| {
        let handles: Vec<_> = TARGETS
            .iter()
            .map(|t| {
                let (rows, setup) = (&rows, &setup);
                scope.spawn(move || (*t, run_target(t, rows, setup)))
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    let accepted = accepted();
    let non_empty: BTreeMap<&str, bool> = rows
        .iter()
        .map(|r| {
            let exp = expected(&r.id);
            let rows = exp["row_count"].as_u64().unwrap_or(0);
            let changed = exp["affected_rows"].as_u64().unwrap_or(0);
            (r.id.as_str(), rows + changed > 0)
        })
        .collect();
    let used: BTreeMap<&str, Vec<&str>> = rows
        .iter()
        .map(|r| (r.id.as_str(), constructs(&r.sql)))
        .collect();

    let mut problems = Vec::new();
    let mut lines = vec![
        "## HANA corpus on Eunomia: PostgreSQL and DuckDB against HANA's rows".to_string(),
        String::new(),
        "| target | HANA ok | not translated | compared | non-empty | match | non-empty match \
         | accepted | failing |"
            .to_string(),
        "|---|---|---|---|---|---|---|---|---|".to_string(),
    ];
    let mut modes_lines = vec![
        "| target | changed rows | multiset | sequence | tie runs | ties, keys not columns (multiset) |"
            .to_string(),
        "|---|---|---|---|---|---|".to_string(),
    ];
    let mut legacy_lines = vec![
        "| target | both match | only new matches | only legacy matches | neither |".to_string(),
        "|---|---|---|---|---|".to_string(),
    ];
    let mut legacy_errors: BTreeMap<(&str, String), usize> = BTreeMap::new();
    let mut per_construct: BTreeMap<(&str, &str), Counts> = BTreeMap::new();
    let mut matched_both: BTreeMap<&str, usize> = BTreeMap::new();
    let mut accepted_groups: BTreeMap<(bool, &str), usize> = BTreeMap::new();
    let mut compared_keys: BTreeSet<(String, String)> = BTreeSet::new();
    let out_dir = std::env::var_os("HANA_EUNOMIA_OUT").map(PathBuf::from);
    for (target, outcomes) in &results {
        let mut c = Counts::default();
        let mut not_translated = 0;
        let mut modes: BTreeMap<Mode, usize> = BTreeMap::new();
        let mut legacy_outcomes = [0usize; 4];
        let mut details = String::new();
        for o in outcomes {
            let key = (o.id.clone(), target.to_string());
            let (state, reason) = match &o.status {
                Status::NotTranslated(construct) => {
                    not_translated += 1;
                    ("not translated", construct.clone())
                }
                Status::Match => {
                    if accepted.contains_key(&key) {
                        problems.push(format!(
                            "{} on {target} matches HANA now: remove it from accepted_differences.toml",
                            o.id
                        ));
                    }
                    ("match", String::new())
                }
                Status::Differs(why) => match accepted.get(&key) {
                    Some(a) if why.contains(&a.error) => {
                        *accepted_groups
                            .entry((a.bug, a.reason.as_str()))
                            .or_default() += 1;
                        ("accepted", why.clone())
                    }
                    Some(a) => {
                        problems.push(format!(
                            "{} on {target} differs, but not with the accepted {:?}: {why}",
                            o.id, a.error
                        ));
                        ("failing", why.clone())
                    }
                    None => {
                        problems.push(format!("{} on {target}: {why}", o.id));
                        ("failing", why.clone())
                    }
                },
            };
            if !matches!(o.status, Status::NotTranslated(_)) {
                compared_keys.insert(key);
                let ne = non_empty[o.id.as_str()];
                c.add(ne, state);
                for k in &used[o.id.as_str()] {
                    per_construct
                        .entry((*k, *target))
                        .or_default()
                        .add(ne, state);
                }
            }
            if let Some(mode) = o.mode {
                *modes.entry(mode).or_default() += 1;
            }
            let new_ok = matches!(o.status, Status::Match);
            let legacy_ok = matches!(o.legacy, Status::Match);
            legacy_outcomes[match (new_ok, legacy_ok) {
                (true, true) => 0,
                (true, false) => 1,
                (false, true) => 2,
                (false, false) => 3,
            }] += 1;
            let legacy_reason = match &o.legacy {
                Status::Differs(why) => {
                    if why.starts_with("error: ") {
                        *legacy_errors.entry((*target, error_kind(why))).or_default() += 1;
                    }
                    why.clone()
                }
                _ => String::new(),
            };
            details.push_str(
                &json!({
                    "id": o.id,
                    "state": state,
                    "reason": reason,
                    "mode": o.mode.map(|m| format!("{m:?}")),
                    "legacy": if legacy_ok { "match" } else { "differs" },
                    "legacy_reason": legacy_reason,
                    "constructs": used[o.id.as_str()],
                    "sql": o.sql,
                    "rows": o.sample,
                })
                .to_string(),
            );
            details.push('\n');
        }
        if let Some(dir) = &out_dir {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(format!("{target}.jsonl")), details).unwrap();
        }
        lines.push(format!(
            "| {target} | {} | {not_translated} | {} | {} | {} | {} | {} | {} |",
            outcomes.len(),
            c.compared,
            c.non_empty,
            c.matched,
            c.non_empty_matched,
            c.accepted,
            c.failed
        ));
        let m = |mode| modes.get(&mode).copied().unwrap_or(0);
        modes_lines.push(format!(
            "| {target} | {} | {} | {} | {} | {} |",
            m(Mode::Changed),
            m(Mode::Multiset),
            m(Mode::Sequence),
            m(Mode::Runs),
            m(Mode::TiesUnmapped)
        ));
        let [a, b, l, n] = legacy_outcomes;
        legacy_lines.push(format!("| {target} | {a} | {b} | {l} | {n} |"));
    }
    for key in accepted.keys().filter(|k| !compared_keys.contains(*k)) {
        problems.push(format!(
            "{} on {} is accepted but not compared: remove it from accepted_differences.toml",
            key.0, key.1
        ));
    }
    // Constructs checked against HANA's rows: a non-empty statement using them matches on both.
    let both: Vec<BTreeSet<&str>> = results
        .iter()
        .map(|(_, outcomes)| {
            outcomes
                .iter()
                .filter(|o| matches!(o.status, Status::Match) && non_empty[o.id.as_str()])
                .map(|o| o.id.as_str())
                .collect()
        })
        .collect();
    for id in both[0].intersection(&both[1]) {
        for k in &used[id] {
            *matched_both.entry(*k).or_default() += 1;
        }
    }
    let checked: BTreeSet<&str> = matched_both.keys().copied().collect();
    let pinned: BTreeSet<&str> = HANA_ROW_CHECKED.iter().copied().collect();
    if checked != pinned {
        problems.push(format!(
            "HANA_ROW_CHECKED is {pinned:?}, but the constructs with a non-empty matching \
             statement on both targets are {checked:?}"
        ));
    }

    lines.push(String::new());
    lines.push("How the results were compared:".to_string());
    lines.push(String::new());
    lines.extend(modes_lines);
    lines.push(String::new());
    lines.push(
        "| construct | target | compared | non-empty | match | non-empty match | accepted | failing |"
            .to_string(),
    );
    lines.push("|---|---|---|---|---|---|---|---|".to_string());
    for ((k, t), c) in &per_construct {
        lines.push(format!(
            "| {k} | {t} | {} | {} | {} | {} | {} | {} |",
            c.compared, c.non_empty, c.matched, c.non_empty_matched, c.accepted, c.failed
        ));
    }
    lines.push(String::new());
    lines.push(format!(
        "Checked against HANA's rows (non-empty, matching on both targets): {}",
        matched_both
            .iter()
            .map(|(k, n)| format!("{k} ({n})"))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    let unchecked: Vec<&str> = common::hana_corpus::CONSTRUCTS
        .iter()
        .copied()
        .filter(|k| !checked.contains(k))
        .collect();
    lines.push(format!(
        "Relying on reference-manual values only: {}",
        unchecked.join(", ")
    ));
    lines.push(String::new());
    lines.push("Accepted differences:".to_string());
    for ((bug, reason), n) in accepted_groups.iter().rev() {
        lines.push(format!(
            "- {}{n} comparisons: {reason}",
            if *bug { "bug, " } else { "" }
        ));
    }
    lines.push(String::new());
    lines.push(
        "### Legacy D2E translation (corpus `legacy_postgresql`/`legacy_duckdb`) against HANA's rows \
         (summary only)"
            .to_string(),
    );
    lines.push(String::new());
    lines.extend(legacy_lines);
    lines.push(String::new());
    lines.push("| target | legacy error | statements |".to_string());
    lines.push("|---|---|---|".to_string());
    let mut errors: Vec<_> = legacy_errors.into_iter().collect();
    errors.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    for ((t, kind), n) in errors {
        lines.push(format!("| {t} | {} | {n} |", kind.replace('|', "\\|")));
    }
    lines.push(String::new());
    lines.push(format!("Failing ({}):", problems.len()));
    lines.extend(problems.iter().map(|p| format!("- {p}")));
    let summary = lines.join("\n");
    println!("{summary}");
    if let Some(path) = std::env::var_os("HANA_EUNOMIA_SUMMARY") {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(f, "{summary}").unwrap();
    }
    assert!(
        problems.is_empty(),
        "{} differences from HANA's rows are not accepted:\n{}",
        problems.len(),
        problems.join("\n")
    );
}
