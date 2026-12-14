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
//! reason (`bug = true` where the translation is wrong). The summary goes to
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

/// A cell as compared: see the module docs. `ty` is HANA's column type.
fn canonical(cell: Option<&str>, ty: &str) -> String {
    let Some(s) = cell else {
        return "NULL".to_string();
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

/// Why `out` is not HANA's result `exp`, if it is not.
fn compare(exp: &Json, out: &Output) -> Result<(), String> {
    match out {
        Output::Affected(n) => match exp["affected_rows"].as_u64() {
            Some(e) if e == *n => Ok(()),
            e => Err(format!("{n} rows changed, HANA {e:?}")),
        },
        Output::Rows(rows) => {
            let types: Vec<&str> = exp["columns"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c["type"].as_str().unwrap_or(""))
                .collect();
            let expected: Vec<Vec<String>> = exp["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| {
                    r.as_array()
                        .unwrap()
                        .iter()
                        .zip(&types)
                        .map(|(v, ty)| canonical(json_cell(v).as_deref(), ty))
                        .collect()
                })
                .collect();
            if let Some(r) = rows.iter().find(|r| r.len() != types.len()) {
                return Err(format!("{} columns, HANA {}", r.len(), types.len()));
            }
            let mut actual: Vec<Vec<String>> = rows
                .iter()
                .map(|r| {
                    r.iter()
                        .zip(&types)
                        .map(|(v, ty)| canonical(v.as_deref(), ty))
                        .collect()
                })
                .collect();
            if actual.len() != expected.len() {
                return Err(format!("{} rows, HANA {}", actual.len(), expected.len()));
            }
            let sequence =
                exp["ordered"].as_bool() == Some(true) && exp["ties"].as_bool() == Some(false);
            let mut expected = expected;
            if !sequence {
                actual.sort();
                expected.sort();
            }
            match actual.iter().zip(&expected).position(|(a, e)| a != e) {
                None => Ok(()),
                Some(i) => Err(format!(
                    "{} row {i}: {:?}, HANA {:?}",
                    if sequence { "ordered" } else { "sorted" },
                    actual[i],
                    expected[i]
                )),
            }
        }
    }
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
    sql: Option<String>,
    sample: Vec<Vec<Option<String>>>,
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
    rows.iter()
        .map(|r| {
            let exp = expected(&r.id);
            let sql = match translate_row(r, target) {
                Ok(sql) => bind_literals(&sql, &r.params, &values),
                Err(construct) => {
                    return Outcome {
                        id: r.id.clone(),
                        status: Status::NotTranslated(construct),
                        sql: None,
                        sample: Vec::new(),
                    }
                }
            };
            let dml = exp.get("affected_rows").is_some();
            let keep = r
                .sql
                .trim_start()
                .to_ascii_uppercase()
                .starts_with(&format!("INSERT INTO {PLUGIN_TABLE}").to_ascii_uppercase());
            let (status, sample) = match engine.run(&sql, dml, keep) {
                Ok(out) => {
                    let sample = match &out {
                        Output::Rows(rows) => rows.iter().take(20).cloned().collect(),
                        Output::Affected(n) => vec![vec![Some(n.to_string())]],
                    };
                    match compare(&exp, &out) {
                        Ok(()) => (Status::Match, sample),
                        Err(why) => (Status::Differs(why), sample),
                    }
                }
                Err(e) => (Status::Differs(format!("error: {e}")), Vec::new()),
            };
            Outcome {
                id: r.id.clone(),
                status,
                sql: Some(sql),
                sample,
            }
        })
        .collect()
}

/// `accepted_differences.toml`: `[[accepted]]` groups with `reason`, `bug`, `targets` and `ids`,
/// as `(id, target) -> (reason, bug)`.
fn accepted() -> BTreeMap<(String, String), (String, bool)> {
    let path = hana_dir().join("accepted_differences.toml");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let table: toml::Table = toml::from_str(&text).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let mut out = BTreeMap::new();
    let groups = table.get("accepted").and_then(|g| g.as_array());
    for group in groups.into_iter().flatten() {
        let reason = group
            .get("reason")
            .and_then(|r| r.as_str())
            .unwrap_or_default()
            .to_string();
        assert!(
            !reason.trim().is_empty(),
            "accepted difference without a reason"
        );
        let bug = group.get("bug").and_then(|b| b.as_bool()).unwrap_or(false);
        let list = |key: &str| -> Vec<String> {
            group
                .get(key)
                .and_then(|v| v.as_array())
                .unwrap_or_else(|| panic!("accepted difference without {key}: {reason}"))
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect()
        };
        for t in list("targets") {
            assert!(TARGETS.contains(&t.as_str()), "unknown target {t}");
            for id in list("ids") {
                let previous = out.insert((id.clone(), t.clone()), (reason.clone(), bug));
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
    accepted: usize,
    failed: usize,
}

impl Counts {
    fn add(&mut self, non_empty: bool, state: &str) {
        self.compared += 1;
        self.non_empty += usize::from(non_empty);
        match state {
            "match" => self.matched += 1,
            "accepted" => self.accepted += 1,
            _ => self.failed += 1,
        }
    }
}

#[test]
#[ignore = "needs PG_URL and EUNOMIA_SETUP (tools/hana/eunomia_setup.py); run with --include-ignored"]
fn corpus_runs_on_eunomia() {
    let setup = PathBuf::from(std::env::var("EUNOMIA_SETUP").expect("EUNOMIA_SETUP must be set"));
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
        "| target | HANA ok | not translated | compared | non-empty | match | accepted | failing |"
            .to_string(),
        "|---|---|---|---|---|---|---|---|".to_string(),
    ];
    let mut per_construct: BTreeMap<(&str, &str), Counts> = BTreeMap::new();
    let mut matched_both: BTreeMap<&str, usize> = BTreeMap::new();
    let mut accepted_groups: BTreeMap<(bool, &str), Vec<String>> = BTreeMap::new();
    let out_dir = std::env::var_os("HANA_EUNOMIA_OUT").map(PathBuf::from);
    for (target, outcomes) in &results {
        let mut c = Counts::default();
        let mut not_translated = 0;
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
                    Some((reason, bug)) => {
                        accepted_groups
                            .entry((*bug, reason.as_str()))
                            .or_default()
                            .push(format!("{} on {target}", o.id));
                        ("accepted", why.clone())
                    }
                    None => {
                        problems.push(format!("{} on {target}: {why}", o.id));
                        ("failing", why.clone())
                    }
                },
            };
            if !matches!(o.status, Status::NotTranslated(_)) {
                let ne = non_empty[o.id.as_str()];
                c.add(ne, state);
                for k in &used[o.id.as_str()] {
                    per_construct
                        .entry((*k, *target))
                        .or_default()
                        .add(ne, state);
                }
            }
            details.push_str(
                &json!({
                    "id": o.id,
                    "state": state,
                    "reason": reason,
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
            "| {target} | {} | {not_translated} | {} | {} | {} | {} | {} |",
            outcomes.len(),
            c.compared,
            c.non_empty,
            c.matched,
            c.accepted,
            c.failed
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
    lines.push(
        "| construct | target | compared | non-empty | match | accepted | failing |".to_string(),
    );
    lines.push("|---|---|---|---|---|---|---|".to_string());
    for ((k, t), c) in &per_construct {
        lines.push(format!(
            "| {k} | {t} | {} | {} | {} | {} | {} |",
            c.compared, c.non_empty, c.matched, c.accepted, c.failed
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
    for ((bug, reason), cases) in accepted_groups.iter().rev() {
        lines.push(format!(
            "- {}{} comparisons: {reason}",
            if *bug { "bug, " } else { "" },
            cases.len()
        ));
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
