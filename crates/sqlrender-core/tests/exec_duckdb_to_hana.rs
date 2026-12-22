//! DuckDB → HANA translations checked by value: each probe of
//! `fixtures/duckdb_to_hana/probes.jsonl` runs on DuckDB (the truth) and, translated by
//! [`translate_duckdb_to_hana_with_params`], on HANA Express, both seeded from
//! `fixtures/duckdb_to_hana/seed.sql`. The results must be equal: the same columns and the same
//! rows (as a multiset, or in order when the probe's `ORDER BY` determines it).
//!
//! ## The DuckDB truth is trex's view of the HANA tables
//!
//! trex's DuckDB path reads HANA tables through the hana extension's scan, whose column types
//! are `map_hana_type` (trex `plugins/hana/src/hana_scan.rs`): `TINYINT`/`SMALLINT` →
//! `SMALLINT`, `DECIMAL` → `DOUBLE`, `REAL` → `FLOAT`, and `DATE`, `TIME`, `SECONDDATE`,
//! `TIMESTAMP` → `VARCHAR` text, a timestamp normalised by `normalize_hana_timestamp`
//! (`YYYY-MM-DD hh:mm:ss[.fff]`, trailing fractional zeros and a bare `.` dropped). So the seed
//! runs on DuckDB in schema `h.seed` with its native types, and the probes read `h.probe`: each
//! table again, every column cast to that type and text form ([`trex_column`]). A probe such as
//! `d = ts` compares `VARCHAR` with `VARCHAR` on DuckDB, as it does in trex.
//!
//! The seed is written for HANA. DuckDB reads it with HANA's own types spelled as DuckDB's
//! nearest ([`duckdb_spelling`]): `CREATE COLUMN TABLE` as `CREATE TABLE`, `TINYINT` (0 to 255)
//! as `UTINYINT`, `SECONDDATE` as `TIMESTAMP_S`, `SMALLDECIMAL` as `DECIMAL(16,6)`.
//!
//! HANA's values go through the same mapping ([`trex_value`]), then are normalised to the DuckDB
//! type of their column (the outer `CAST` trex applies to a pushed-down result).
//!
//! ## Columns
//!
//! - Names: trex reads the pushed-down result by position and names its columns as DuckDB's
//!   `DESCRIBE` of the statement does. HANA's result must therefore be exactly `c1` … `cN`, as
//!   many as DuckDB's.
//! - Types: each HANA result column's type through `map_hana_type` must be DuckDB's type of that
//!   column, or differ from it only in a way trex's outer `CAST` to DuckDB's type removes without
//!   changing a value ([`cast_removes`]): another integer type (see there), `SMALLINT`,
//!   `INTEGER`, `BIGINT` or `FLOAT` → `DOUBLE`, and the ISO text of a HANA `DATE` → `DATE` or of
//!   a `TIMESTAMP`/`SECONDDATE` → `TIMESTAMP`.
//!
//! ## Rows
//!
//! Each probe says whether the DuckDB truth has rows (`"rows": "nonempty"`, the default, or
//! `"empty"`), so a probe cannot pass by comparing two empty results unintentionally.
//!
//! ## Expectations
//!
//! - `"expect": "agrees"`: translated, and equal. `DOUBLE`/`FLOAT` values compare bit for bit,
//!   unless the probe says `"approx": true` (13 significant digits; it must say why in `"note"`).
//!   A probe that agrees only approximately fails with both values shown.
//! - `"expect": "unsupported"`: the translation is [`TranslateError::Unsupported`] with a
//!   construct containing the probe's `"declines"` text.
//! - `"expect": "hana-error"`: translated, DuckDB returns its rows, and HANA raises an error whose
//!   code and text contain the probe's `"error"` text (trex then falls back to the DuckDB path).
//! - `"expect": "not-admitted"`: translated, but [`PushdownSql::admits`] rejects the probe's
//!   parameter values, so trex runs the statement on DuckDB. On HANA Express the probe still runs
//!   on both engines, and whether they would agree is reported, without failing.
//!
//! ## Parameters
//!
//! A probe with `"params"` (`[{"type": "VARCHAR", "value": "ss"}, {"type": "INTEGER", "value":
//! null}, …]`, `$1` first) is translated with those DuckDB types
//! ([`translate_duckdb_to_hana_with_params`]). DuckDB runs it prepared, the values bound
//! (`DESCRIBE`, which binds none, reads it with each `$n` as `CAST(NULL AS type)`); HANA runs the
//! translation prepared, through hdbconnect, each `?` bound to the value of the parameter
//! [`PushdownSql::binds`] names (a text as a string, an integer as an `i64`, `NULL`), as trex
//! binds them. An `agrees` probe's values must be admitted ([`PushdownSql::admits`]). Failure
//! messages name a probe's parameters by type, never by value: with parameters, an engine's
//! error shows its kind only and differing rows their number only.
//!
//! `"note"` says why a probe is as it is.
//!
//! ## The DuckDB truth of a HANA DECIMAL
//!
//! trex's scan turns a HANA `DECIMAL` into a `DOUBLE` by hdbconnect's `BigDecimal::to_f64`. The
//! truth's `DOUBLE` for each seeded decimal is that same conversion of its text, computed here
//! ([`decimal_f64`]) and looked up by the probe table, not DuckDB's own `CAST`.
//!
//! On DuckDB the probe tables are in schema `probe` of an in-memory database attached as `h`, and
//! probes name them `h.probe.<table>`, as a DuckDB session names the tables of an attached HANA
//! database. On HANA they are in schema `PROBE`; the [`HanaCatalog`] is read from
//! `SYS.TABLE_COLUMNS`.
//!
//! `probes_on_duckdb` needs no HANA (it checks every probe runs on DuckDB and that the expected
//! translations happen, with a catalog derived from DuckDB's). `probes_agree_on_hana_express`
//! needs `HANA_TEST_URL` (an `hdbsql://` or `hdbsqls://` URL) and runs in the `db-exec`
//! workflow. With `DUCKDB_TO_HANA_SUMMARY` set, the outcome table is appended to that file.

use duckdb::types::{TimeUnit, Value};
use hdbconnect::{HdbValue, TypeId};
use polyglot_sql::expressions::{Cast, DataType, Null};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{Dialect, DialectType, Expression};
use serde::{Deserialize, Serialize};
use sqlrender_core::{
    translate_duckdb_to_hana_with_params, DuckDbParamType, HanaCatalog, HanaColumn, HanaTable,
    ParamValue, PushdownSql, TranslateError,
};
use std::fmt::Write as _;
use std::path::PathBuf;

/// The DuckDB catalog alias the probes use, and the HANA schema of the seeded tables.
const ALIAS: &str = "h";
const HANA_SCHEMA: &str = "PROBE";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Probe {
    id: String,
    sql: String,
    expect: Expect,
    /// The probe's `ORDER BY` determines the order of every row: compare row sequences.
    #[serde(default)]
    ordered: bool,
    /// For an `agrees` probe whose HANA SQL has a top-level `ORDER BY` that leaves ties (so
    /// not `ordered`): compare as a multiset anyway. The `note` gives the reason.
    #[serde(default)]
    ties: bool,
    /// For `unsupported`: text the decline's construct contains.
    #[serde(default)]
    declines: Option<String>,
    /// For `hana-error`: text HANA's error (`[code] text`) contains.
    #[serde(default)]
    error: Option<String>,
    /// Compare `DOUBLE`/`FLOAT` values to 13 significant digits instead of bit for bit.
    #[serde(default)]
    approx: bool,
    /// Whether the DuckDB truth has rows.
    #[serde(default)]
    rows: Emptiness,
    /// Why the probe is as it is.
    #[serde(default)]
    note: Option<String>,
    /// The parameters `$1` … (see "Parameters").
    #[serde(default)]
    params: Vec<ProbeParam>,
}

/// A parameter of a probe: its DuckDB type and its value (`null`, a string or an integer).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProbeParam {
    #[serde(rename = "type")]
    param_type: String,
    value: serde_json::Value,
}

/// The type, never the value.
impl std::fmt::Debug for ProbeParam {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ProbeParam({}, <redacted>)", self.param_type)
    }
}

/// A value as hdbconnect binds it: `None` is `NULL`.
#[derive(Clone, Serialize)]
#[serde(untagged)]
enum Bound {
    Text(String),
    Integer(i64),
}

/// The kind and a text's length, never the value.
impl std::fmt::Debug for Bound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Bound::Text(s) => write!(f, "Text(<{} bytes>)", s.len()),
            Bound::Integer(_) => f.write_str("Integer(<redacted>)"),
        }
    }
}

impl ProbeParam {
    fn duckdb_type(&self) -> DuckDbParamType {
        DuckDbParamType::from_duckdb(&self.param_type)
    }

    /// The value as the pushdown checks it.
    fn value(&self) -> ParamValue<'_> {
        match &self.value {
            serde_json::Value::Null => ParamValue::Null,
            serde_json::Value::String(s) => ParamValue::Text(s),
            serde_json::Value::Number(n) => ParamValue::Integer(
                n.as_i64()
                    .unwrap_or_else(|| panic!("a {} parameter: not an i64", self.param_type)),
            ),
            _ => panic!(
                "a {} parameter: neither null, a string nor an integer",
                self.param_type
            ),
        }
    }

    /// The value as DuckDB binds it, of the parameter's type.
    fn duckdb_value(&self) -> Value {
        let range = || format!("a {} parameter out of range", self.param_type);
        let int = |n: i64| -> Value {
            match self.duckdb_type() {
                DuckDbParamType::TinyInt => {
                    Value::TinyInt(i8::try_from(n).unwrap_or_else(|_| panic!("{}", range())))
                }
                DuckDbParamType::SmallInt => {
                    Value::SmallInt(i16::try_from(n).unwrap_or_else(|_| panic!("{}", range())))
                }
                DuckDbParamType::Integer => {
                    Value::Int(i32::try_from(n).unwrap_or_else(|_| panic!("{}", range())))
                }
                _ => Value::BigInt(n),
            }
        };
        match self.value() {
            ParamValue::Null => Value::Null,
            ParamValue::Text(s) => Value::Text(s.to_string()),
            ParamValue::Integer(n) => int(n),
        }
    }

    /// The value as hdbconnect binds it.
    fn bound(&self) -> Option<Bound> {
        match self.value() {
            ParamValue::Null => None,
            ParamValue::Text(s) => Some(Bound::Text(s.to_string())),
            ParamValue::Integer(n) => Some(Bound::Integer(n)),
        }
    }

    /// `CAST(NULL AS type)` for DuckDB's `DESCRIBE`: the parameter's type, without its value.
    fn typed_null(&self) -> Expression {
        let to = match self.duckdb_type() {
            DuckDbParamType::Varchar => DataType::VarChar {
                length: None,
                parenthesized_length: false,
            },
            DuckDbParamType::TinyInt => DataType::TinyInt { length: None },
            DuckDbParamType::SmallInt => DataType::SmallInt { length: None },
            DuckDbParamType::Integer => DataType::Int {
                length: None,
                integer_spelling: true,
            },
            DuckDbParamType::BigInt => DataType::BigInt { length: None },
            DuckDbParamType::Other => panic!("a parameter of type {}", self.param_type),
        };
        Expression::Cast(Box::new(Cast {
            this: Expression::Null(Null),
            to,
            trailing_comments: Vec::new(),
            double_colon_syntax: false,
            format: None,
            default: None,
            inferred_type: None,
        }))
    }
}

impl Probe {
    fn types(&self) -> Vec<DuckDbParamType> {
        self.params.iter().map(ProbeParam::duckdb_type).collect()
    }

    fn values(&self) -> Vec<ParamValue<'_>> {
        self.params.iter().map(ProbeParam::value).collect()
    }

    /// The parameters by type, for messages (never their values).
    fn param_types(&self) -> String {
        let types: Vec<&str> = self.params.iter().map(|p| p.param_type.as_str()).collect();
        types.join(", ")
    }
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
enum Emptiness {
    #[default]
    Nonempty,
    Empty,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Expect {
    Agrees,
    Unsupported,
    /// Translated, DuckDB returns rows, HANA raises an error: trex falls back to the DuckDB
    /// path on a HANA error (`on` mode), so the result is still DuckDB's. Reported as a finding.
    #[serde(rename = "hana-error")]
    HanaError,
    /// Translated, but the probe's parameter values are not admitted (trex runs it on DuckDB).
    #[serde(rename = "not-admitted")]
    NotAdmitted,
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
        assert_eq!(
            p.error.is_some(),
            p.expect == Expect::HanaError,
            "{}: `error` goes with, and only with, `hana-error`",
            p.id
        );
        assert!(
            p.declines.is_none() || p.expect == Expect::Unsupported,
            "{}: `declines` on a probe that is not `unsupported`",
            p.id
        );
        assert!(
            !p.approx || p.note.is_some(),
            "{}: `approx` needs a `note` saying why",
            p.id
        );
        for param in &p.params {
            if p.expect != Expect::Unsupported {
                // Each value must read as its type (panics otherwise).
                let _ = param.duckdb_value();
            }
        }
        assert!(
            p.expect != Expect::NotAdmitted || !p.params.is_empty(),
            "{}: `not-admitted` without parameters",
            p.id
        );
    }
    probes
}

/// HANA's types of the seed as DuckDB's nearest, for DuckDB (see the module documentation):
/// whole words outside quotes, in `CREATE` statements only.
fn duckdb_spelling(statement: &str) -> String {
    if !statement
        .trim_start()
        .to_ascii_uppercase()
        .starts_with("CREATE")
    {
        return statement.to_string();
    }
    let statement = statement.replacen("CREATE COLUMN TABLE", "CREATE TABLE", 1);
    let mut out = String::with_capacity(statement.len());
    let mut word = String::new();
    let mut quoted = false;
    let flush = |word: &mut String, out: &mut String| {
        out.push_str(match word.as_str() {
            "TINYINT" => "UTINYINT",
            "SECONDDATE" => "TIMESTAMP_S",
            "SMALLDECIMAL" => "DECIMAL(16,6)",
            w => w,
        });
        word.clear();
    };
    for c in statement.chars() {
        if !quoted && (c.is_ascii_alphanumeric() || c == '_') {
            word.push(c);
            continue;
        }
        flush(&mut word, &mut out);
        if c == '"' || c == '\'' {
            quoted = !quoted;
        }
        out.push(c);
    }
    flush(&mut word, &mut out);
    out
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

    /// What HANA's catalog would be after the seed, derived from DuckDB's native seed: unquoted (lower
    /// case) names in upper case, DuckDB types as HANA names them. For the test without HANA.
    fn like_hana(duck: &duckdb::Connection) -> Self {
        let mut stmt = duck
            .prepare(
                "SELECT table_name, column_name, data_type FROM information_schema.columns \
                 WHERE table_catalog = 'h' AND table_schema = 'seed' \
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
                // The seed's HANA type (see `duckdb_spelling`).
                let data_type = match data_type.as_str() {
                    "VARCHAR" => "NVARCHAR".to_string(),
                    "UTINYINT" => "TINYINT".to_string(),
                    "TIMESTAMP_S" => "SECONDDATE".to_string(),
                    "FLOAT" => "REAL".to_string(),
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

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// The select-list item giving column `name` of native DuckDB type `data_type` as trex's scan of
/// the HANA column shows it (`map_hana_type`, `normalize_hana_timestamp`), named as before.
fn trex_column(name: &str, data_type: &str) -> String {
    let c = quote(name);
    let e = match data_type {
        // HANA's TINYINT is DuckDB's UTINYINT here (see `duckdb_spelling`).
        "UTINYINT" | "SMALLINT" => format!("CAST({c} AS SMALLINT)"),
        "FLOAT" | "REAL" => format!("CAST({c} AS FLOAT)"),
        // hdbconnect's DECIMAL to f64, looked up (see `decimal_f64`).
        t if t.starts_with("DECIMAL") => {
            format!("(SELECT m.v FROM {DECIMAL_F64} AS m WHERE m.text = CAST({c} AS VARCHAR))")
        }
        "DATE" => format!("CAST({c} AS VARCHAR)"),
        // HANA's TIME has no fraction: `hh:mm:ss`.
        "TIME" => format!("CAST({c} AS VARCHAR)"),
        // HANA's SECONDDATE (see `duckdb_spelling`): no fraction.
        "TIMESTAMP_S" => format!("strftime({c}, '%Y-%m-%d %H:%M:%S')"),
        "TIMESTAMP" => {
            let base = format!("strftime({c}, '%Y-%m-%d %H:%M:%S')");
            let micros = format!("epoch_us({c}) % 1000000");
            format!(
                "CASE WHEN {micros} = 0 THEN {base} ELSE {base} || '.' || \
                 rtrim(lpad(CAST({micros} AS VARCHAR), 6, '0'), '0') END"
            )
        }
        "BOOLEAN" | "INTEGER" | "BIGINT" | "DOUBLE" | "VARCHAR" => c.clone(),
        other => panic!("seed column {name}: no trex mapping modelled for DuckDB {other}"),
    };
    format!("{e} AS {c}")
}

/// The DuckDB table holding, for each seeded decimal's text, the `DOUBLE` trex's scan makes of it.
const DECIMAL_F64: &str = "h.main.decimal_f64";

/// A decimal's `DOUBLE` as trex's scan makes it: hdbconnect hands a HANA `DECIMAL` over as a
/// `BigDecimal`, and `try_into::<f64>()` is `BigDecimal::to_f64`.
fn decimal_f64(text: &str) -> f64 {
    use bigdecimal::ToPrimitive as _;
    let d: bigdecimal::BigDecimal = text
        .parse()
        .unwrap_or_else(|e| panic!("decimal {text}: {e}"));
    d.to_f64()
        .unwrap_or_else(|| panic!("decimal {text}: no f64"))
}

/// An in-memory DuckDB database with the seed in `h.seed` (native types) and the probe tables
/// in `h.probe` (trex's types, see the module documentation).
fn duckdb_seeded() -> duckdb::Connection {
    let conn = duckdb::Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "ATTACH ':memory:' AS h; CREATE SCHEMA h.seed; CREATE SCHEMA h.probe; USE h.seed;",
    )
    .unwrap();
    for s in seed_statements() {
        let s = duckdb_spelling(&s);
        conn.execute_batch(&s)
            .unwrap_or_else(|e| panic!("DuckDB seed: {e}\n{s}"));
    }
    let mut stmt = conn
        .prepare(
            "SELECT table_name, column_name, data_type FROM information_schema.columns \
             WHERE table_catalog = 'h' AND table_schema = 'seed' \
             ORDER BY table_name, ordinal_position",
        )
        .unwrap();
    let columns: Vec<(String, String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    drop(stmt);
    conn.execute_batch(&format!(
        "CREATE TABLE {DECIMAL_F64} (text VARCHAR, v DOUBLE)"
    ))
    .unwrap();
    for (table, column, data_type) in &columns {
        if !data_type.starts_with("DECIMAL") {
            continue;
        }
        let (t, c) = (quote(table), quote(column));
        let mut stmt = conn
            .prepare(&format!(
                "SELECT DISTINCT CAST({c} AS VARCHAR) FROM h.seed.{t} WHERE {c} IS NOT NULL"
            ))
            .unwrap();
        let texts: Vec<String> = stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        for text in texts {
            conn.execute(
                &format!("INSERT INTO {DECIMAL_F64} VALUES (?, ?)"),
                duckdb::params![text, decimal_f64(&text)],
            )
            .unwrap();
        }
    }
    let mut tables: Vec<(String, Vec<String>)> = Vec::new();
    for (table, column, data_type) in columns {
        if tables.last().is_none_or(|(t, _)| *t != table) {
            tables.push((table.clone(), Vec::new()));
        }
        let items = &mut tables.last_mut().expect("pushed above").1;
        items.push(trex_column(&column, &data_type));
    }
    for (table, items) in tables {
        let t = quote(&table);
        let s = format!(
            "CREATE TABLE h.probe.{t} AS SELECT {} FROM h.seed.{t}",
            items.join(", ")
        );
        conn.execute_batch(&s)
            .unwrap_or_else(|e| panic!("DuckDB probe table: {e}\n{s}"));
    }
    conn
}

/// The HANA database of `HANA_TEST_URL` with the seed in a new schema `PROBE`. The URL is never
/// printed (it holds the password).
fn hana_seeded() -> hdbconnect::Connection {
    let conn = hana_connect();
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

/// A connection to the HANA database of `HANA_TEST_URL` (never printed: it holds the password).
fn hana_connect() -> hdbconnect::Connection {
    let url = std::env::var("HANA_TEST_URL").expect("HANA_TEST_URL must be set");
    // ring and aws-lc-rs are both enabled in this test binary, so rustls cannot pick one itself.
    // Deprecated for lacking post-quantum key exchange, which a CI test against HANA Express does
    // not need; ring is the provider hdbconnect is built for.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    hdbconnect::Connection::new(url.as_str())
        .unwrap_or_else(|e| panic!("connect to HANA_TEST_URL: {e}"))
}

/// A result: its column names and types, and its rows.
struct Rows<T, Ty> {
    names: Vec<String>,
    types: Vec<Ty>,
    rows: Vec<Vec<T>>,
}

/// `sql` with each `$n` as `CAST(NULL AS type)` of `params[n - 1]`, for `DESCRIBE`, which
/// binds no parameters: the same column types as the prepared statement, and no value in the
/// SQL text (nor in an error quoting it).
fn typed_nulls(sql: &str, params: &[ProbeParam]) -> Result<String, String> {
    if params.is_empty() {
        return Ok(sql.to_string());
    }
    let dialect = Dialect::get(DialectType::DuckDB);
    let statements = dialect.parse(sql).map_err(|e| e.to_string())?;
    let [statement] =
        <[Expression; 1]>::try_from(statements).map_err(|s| format!("{} statements", s.len()))?;
    let out = transform_all(statement, &|e| {
        Ok(match e {
            Expression::Parameter(p) => {
                match p
                    .index
                    .and_then(|i| params.get((i as usize).checked_sub(1)?))
                {
                    Some(param) => param.typed_null(),
                    None => Expression::Parameter(p),
                }
            }
            other => other,
        })
    })
    .map_err(|e| e.to_string())?;
    dialect.generate(&out).map_err(|e| e.to_string())
}

/// The probe's result on DuckDB (prepared, its parameters bound), its column names and types
/// as `DESCRIBE` gives them.
fn duckdb_rows(conn: &duckdb::Connection, probe: &Probe) -> Result<Rows<Value, String>, String> {
    duckdb_rows_of(conn, &probe.sql, &probe.params)
}

fn duckdb_rows_of(
    conn: &duckdb::Connection,
    sql: &str,
    params: &[ProbeParam],
) -> Result<Rows<Value, String>, String> {
    let described = typed_nulls(sql, params).map_err(|e| format!("DESCRIBE: {e}"))?;
    let mut describe = conn
        .prepare(&format!("DESCRIBE {described}"))
        .map_err(|e| format!("DESCRIBE: {e}"))?;
    let columns: Vec<(String, String)> = describe
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .and_then(|rows| rows.collect())
        .map_err(|e| format!("DESCRIBE: {e}"))?;
    let (names, types) = columns.into_iter().unzip();
    let values: Vec<Value> = params.iter().map(ProbeParam::duckdb_value).collect();
    let run = || -> Result<Vec<Vec<Value>>, String> {
        let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
        let mut rows = stmt
            .query(duckdb::params_from_iter(values))
            .map_err(|e| e.to_string())?;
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
        Ok(out)
    };
    let out = run().map_err(|e| withheld(e, params))?;
    Ok(Rows {
        names,
        types,
        rows: out,
    })
}

/// The translation's result on HANA, its column names and HANA types: prepared, each `?` bound
/// to the value of the parameter [`PushdownSql::binds`] names, where the probe has parameters.
fn hana_rows(
    conn: &hdbconnect::Connection,
    pushdown: &PushdownSql,
    params: &[ProbeParam],
) -> Result<Rows<HdbValue<'static>, TypeId>, String> {
    if params.is_empty() {
        let rs = conn
            .query(pushdown.sql.as_str())
            .map_err(|e| hana_error(&e))?;
        return hana_result(rs);
    }
    let values: Vec<Option<Bound>> = pushdown.binds.iter().map(|&i| params[i].bound()).collect();
    let mut stmt = conn
        .prepare(pushdown.sql.as_str())
        .map_err(|e| hana_error(&e))?;
    let mut run = || -> Result<Rows<HdbValue<'static>, TypeId>, String> {
        let response = stmt.execute(&values).map_err(|e| hana_error(&e))?;
        hana_result(response.into_result_set().map_err(|e| hana_error(&e))?)
    };
    run().map_err(|e| withheld(e, params))
}

/// An error of a statement run with parameter values: its kind (DuckDB's `… Error`, HANA's
/// `[code]`) without its message, which may quote a value. Unchanged without parameters.
fn withheld(e: String, params: &[ProbeParam]) -> String {
    if params.is_empty() {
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

fn hana_result(rs: hdbconnect::ResultSet) -> Result<Rows<HdbValue<'static>, TypeId>, String> {
    let metadata = rs.metadata();
    let names = metadata
        .iter()
        .map(|f| f.displayname().to_string())
        .collect();
    let types = metadata.iter().map(|f| f.type_id()).collect();
    let mut out: Vec<Vec<HdbValue<'static>>> = Vec::new();
    for row in rs {
        out.push(row.map_err(|e| hana_error(&e))?.collect());
    }
    Ok(Rows {
        names,
        types,
        rows: out,
    })
}

/// A HANA error as `[code] text` when the server sent one.
fn hana_error(e: &hdbconnect::HdbError) -> String {
    match e.server_error() {
        Some(se) => format!("[{}] {}", se.code(), se.text()),
        None => e.to_string(),
    }
}

/// DuckDB's type of a HANA result column in trex: `map_hana_type`.
fn trex_type(t: TypeId) -> &'static str {
    match t {
        TypeId::BOOLEAN => "BOOLEAN",
        TypeId::TINYINT | TypeId::SMALLINT => "SMALLINT",
        TypeId::INT => "INTEGER",
        TypeId::BIGINT => "BIGINT",
        TypeId::REAL => "FLOAT",
        TypeId::DOUBLE | TypeId::DECIMAL | TypeId::FIXED8 | TypeId::FIXED12 | TypeId::FIXED16 => {
            "DOUBLE"
        }
        TypeId::BINARY | TypeId::VARBINARY | TypeId::BLOB | TypeId::BLOCATOR | TypeId::BINTEXT => {
            "BLOB"
        }
        _ => "VARCHAR",
    }
}

/// Whether a HANA result column of type `hana`, through `map_hana_type`, has DuckDB's type
/// `duck` up to a difference trex's outer `CAST` to `duck` removes without changing a value:
///
/// - another integer type: a wider one (`TINYINT` → `SMALLINT` → `INTEGER` → `BIGINT` →
///   `HUGEINT`, `TINYINT` only of a parameter), or a
///   narrower one, which HANA may return where DuckDB keeps `SMALLINT` (`s + 1`, `INTEGER` on
///   HANA): the values are compared as numbers, and a value outside DuckDB's type fails trex's
///   cast where DuckDB fails too (it overflows);
/// - `SMALLINT`, `INTEGER`, `BIGINT` or `FLOAT` → `DOUBLE`;
/// - the ISO text of a HANA `DATE` → `DATE`, of a `TIMESTAMP` or `SECONDDATE` → `TIMESTAMP`;
/// - a `DOUBLE` → `DECIMAL(p,s)`: this cast changes the value, and is DuckDB's own conversion
///   of the same `DOUBLE` (the translator's "Decimal output columns"), so the harness applies
///   it to HANA's values first ([`outer_decimal_cast`]).
///
/// Nothing else: no text to a number or date, no `DOUBLE` to an integer.
fn cast_removes(hana: TypeId, duck: &str) -> bool {
    const INTEGERS: [&str; 5] = ["TINYINT", "SMALLINT", "INTEGER", "BIGINT", "HUGEINT"];
    let mapped = trex_type(hana);
    let rank = |t: &str| INTEGERS.iter().position(|i| *i == t);
    mapped == duck
        || (rank(mapped).is_some() && rank(duck).is_some())
        || (duck == "DOUBLE" && (rank(mapped).is_some() || mapped == "FLOAT"))
        || (hana == TypeId::DAYDATE && duck == "DATE")
        || (matches!(hana, TypeId::LONGDATE | TypeId::SECONDDATE) && duck == "TIMESTAMP")
        || (hana == TypeId::DOUBLE && duck.starts_with("DECIMAL("))
}

/// trex's outer `CAST` of a HANA `DOUBLE` column to DuckDB's `DECIMAL(p,s)` (see
/// [`cast_removes`]), run on DuckDB for each value; the result is kept as the `DOUBLE` of its
/// decimal text, which [`hana_cell`] compares as an exact number (the probes' decimals have
/// fewer than 16 significant digits, which a `DOUBLE`'s shortest text keeps).
fn outer_decimal_cast(
    conn: &duckdb::Connection,
    hana: &mut Rows<HdbValue<'static>, TypeId>,
    duck_types: &[String],
) -> Result<(), String> {
    for (i, t) in duck_types.iter().enumerate() {
        if !t.starts_with("DECIMAL(") || hana.types.get(i) != Some(&TypeId::DOUBLE) {
            continue;
        }
        let sql = format!("SELECT CAST(CAST(? AS DOUBLE) AS {t})::VARCHAR");
        for row in &mut hana.rows {
            if let HdbValue::DOUBLE(x) = row[i] {
                let text: String = conn
                    .query_row(&sql, [x], |r| r.get(0))
                    .map_err(|e| format!("outer CAST to {t}: {e}"))?;
                row[i] = HdbValue::DOUBLE(text.parse().map_err(|e| format!("{text}: {e}"))?);
            }
        }
    }
    Ok(())
}

/// A HANA value as trex's scan delivers it (`map_hana_type`, then `write_column`): date and
/// time values as `normalize_hana_timestamp` text, decimals as `DOUBLE`.
fn trex_value(v: &HdbValue<'static>, t: TypeId) -> HdbValue<'static> {
    match (t, v) {
        (_, HdbValue::NULL) => HdbValue::NULL,
        (TypeId::DAYDATE | TypeId::SECONDTIME | TypeId::LONGDATE | TypeId::SECONDDATE, _) => {
            HdbValue::STRING(normalize_hana_timestamp(&v.to_string()))
        }
        // trex: `try_into::<Option<f64>>()`, hdbconnect's DECIMAL to f64 (BigDecimal::to_f64).
        (_, HdbValue::DECIMAL(_)) => match v.clone().try_into::<f64>() {
            Ok(x) => HdbValue::DOUBLE(x),
            Err(_) => v.clone(),
        },
        _ => v.clone(),
    }
}

/// trex's `normalize_hana_timestamp`: `T` to a space, trailing fractional zeros and a bare `.`
/// dropped.
fn normalize_hana_timestamp(s: &str) -> String {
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

/// A float's normal form: bit for bit (Rust's shortest round-trip text, `-0.0` kept), or to 13
/// significant digits.
fn float(x: f64, approximate: bool) -> String {
    if approximate {
        approx(x)
    } else {
        format!("{x:?}")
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
fn duck_cell(v: &Value, approximate: bool) -> (Option<Kind>, Cell) {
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
        Value::Float(x) => (
            Kind::Approx,
            Cell::Approx(float(f64::from(*x), approximate)),
        ),
        Value::Double(x) => (Kind::Approx, Cell::Approx(float(*x, approximate))),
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
fn hana_cell(v: &HdbValue<'static>, kind: Option<Kind>, approximate: bool) -> Cell {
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
            H::DOUBLE(x) => Cell::Approx(float(*x, approximate)),
            H::REAL(x) => Cell::Approx(float(f64::from(*x), approximate)),
            _ => number()
                .and_then(|n| n.parse::<f64>().ok())
                .map_or_else(other, |x| Cell::Approx(float(x, approximate))),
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
        // trex's text of a HANA date or timestamp, under DuckDB's outer CAST to DATE or TIMESTAMP.
        Some(Kind::Date) => match v {
            H::STRING(s) if s.len() == 10 => Cell::Date(s.clone()),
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
            H::STRING(s) if s.len() == 10 => Cell::Timestamp(format!("{s} 00:00:00.000000")),
            H::STRING(s) if s.len() >= 19 => Cell::Timestamp(match s.split_once('.') {
                Some((head, frac)) if frac.len() <= 6 => format!("{head}.{frac:0<6}"),
                Some(_) => s.clone(),
                None => format!("{s}.000000"),
            }),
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
    /// A HANA error, as the probe expects.
    HanaError(String),
    /// Translated, the values not admitted, as the probe expects; whether HANA would agree.
    NotAdmitted(String),
    Failed(String),
}

fn translate(probe: &Probe, catalog: &Catalog) -> Result<PushdownSql, TranslateError> {
    translate_duckdb_to_hana_with_params(&probe.sql, ALIAS, None, catalog, &probe.types())
}

/// A failure when the probe's parameter values are admitted and it says they are not, or the
/// reverse.
fn admission(probe: &Probe, pushdown: &PushdownSql) -> Option<Outcome> {
    let admitted = pushdown.admits(&probe.values());
    let expected = probe.expect != Expect::NotAdmitted;
    (admitted != expected).then(|| {
        Outcome::Failed(format!(
            "the values of the parameters ({}) are {}admitted, the probe says {}",
            probe.param_types(),
            if admitted { "" } else { "not " },
            if expected { "agrees" } else { "not-admitted" },
        ))
    })
}

/// The probe's translation, or its outcome when there is nothing to run.
fn translation(probe: &Probe, catalog: &Catalog) -> Result<PushdownSql, Outcome> {
    match (probe.expect, translate(probe, catalog)) {
        (Expect::Unsupported, Err(TranslateError::Unsupported { construct, .. })) => {
            match &probe.declines {
                Some(d) if construct.contains(d.as_str()) => Err(Outcome::Unsupported),
                Some(d) => Err(Outcome::Failed(format!(
                    "declined as {construct:?}, not as the probe's {d:?}"
                ))),
                None => Err(Outcome::Failed(format!(
                    "no `declines`; this probe is declined as {construct:?}"
                ))),
            }
        }
        (Expect::Unsupported, other) => Err(Outcome::Failed(format!(
            "expected Unsupported, got {other:?}"
        ))),
        (Expect::Agrees | Expect::HanaError | Expect::NotAdmitted, Err(e)) => {
            Err(Outcome::Failed(format!("not translated: {e:?}")))
        }
        (Expect::Agrees | Expect::HanaError | Expect::NotAdmitted, Ok(pushdown)) => {
            if let Some(failed) = admission(probe, &pushdown) {
                return Err(failed);
            }
            if probe.expect == Expect::Agrees {
                if let Some(failed) = order_check(probe, &pushdown.sql) {
                    return Err(Outcome::Failed(failed));
                }
            }
            Ok(pushdown)
        }
    }
}

/// For an `agrees` probe: a top-level `ORDER BY` in the HANA SQL needs `ordered` (compare row
/// sequences) or `ties` with the reason in `note`, so that no written order goes unchecked.
fn order_check(probe: &Probe, hana_sql: &str) -> Option<String> {
    let top = top_level_order_by(hana_sql);
    let noted = probe.note.as_deref().is_some_and(|n| !n.trim().is_empty());
    match (top, probe.ordered, probe.ties) {
        (_, true, true) => Some("both `ordered` and `ties`".into()),
        (true, false, false) => Some(format!(
            "the HANA SQL has a top-level ORDER BY: set `ordered`, or `ties` with the reason \
             in `note`\n    HANA SQL: {hana_sql}"
        )),
        (true, false, true) if !noted => Some("`ties` without the reason in `note`".into()),
        (false, _, true) => Some(format!(
            "`ties`, but the HANA SQL has no top-level ORDER BY\n    HANA SQL: {hana_sql}"
        )),
        _ => None,
    }
}

/// Whether `sql` has `ORDER BY` (any run of whitespace between the words) outside
/// parentheses, quoted identifiers and string literals.
fn top_level_order_by(sql: &str) -> bool {
    let bytes = sql.as_bytes();
    let (mut depth, mut quote) = (0usize, None::<u8>);
    for (i, &b) in bytes.iter().enumerate() {
        match (quote, b) {
            (Some(q), _) if b == q => quote = None,
            (Some(_), _) => {}
            (None, b'\'' | b'"') => quote = Some(b),
            (None, b'(') => depth += 1,
            (None, b')') => depth = depth.saturating_sub(1),
            (None, _) if depth == 0 && order_by_at(bytes, i) => return true,
            _ => {}
        }
    }
    false
}

/// Whether the words `ORDER` and `BY`, in any case and with any run of whitespace (spaces,
/// tabs, newlines) between them, start at `bytes[i]` and stand alone.
fn order_by_at(bytes: &[u8], i: usize) -> bool {
    let word = |at: usize, w: &[u8]| {
        bytes.len() >= at + w.len() && bytes[at..at + w.len()].eq_ignore_ascii_case(w)
    };
    let alone =
        |at: usize| at == 0 || !(bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_');
    if !alone(i) || !word(i, b"ORDER") {
        return false;
    }
    let mut j = i + 5;
    let gap = j;
    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
        j += 1;
    }
    let end = j + 2;
    j > gap
        && word(j, b"BY")
        && (end == bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_'))
}

#[test]
fn top_level_order_by_ignores_nested_and_quoted() {
    assert!(top_level_order_by(r#"SELECT "x" FROM "t" ORDER BY "x""#));
    assert!(!top_level_order_by(
        r#"SELECT RANK() OVER (ORDER BY "x") FROM "t""#
    ));
    assert!(!top_level_order_by(
        r#"SELECT 'ORDER BY' AS "ORDER BY" FROM (SELECT 1 FROM "t" ORDER BY 1 LIMIT 1) AS "s""#
    ));
}

#[test]
fn top_level_order_by_takes_any_whitespace() {
    assert!(top_level_order_by(
        "SELECT \"x\" FROM \"t\" ORDER\nBY \"x\""
    ));
    assert!(top_level_order_by(
        "SELECT \"x\" FROM \"t\" ORDER\tBY \"x\""
    ));
    assert!(top_level_order_by(
        "SELECT \"x\" FROM \"t\"\norder \r\n\t by \"x\""
    ));
    assert!(top_level_order_by(
        "SELECT \"x\" FROM \"t\" ORDER BY\n\"x\""
    ));
    assert!(!top_level_order_by("SELECT \"x\" FROM \"t\" ORDERBY \"x\""));
    assert!(!top_level_order_by("SELECT x_order BY_x FROM \"t\""));
    assert!(!top_level_order_by("SELECT \"x\" FROM \"t\" ORDER BYTES"));
    assert!(!top_level_order_by(
        "SELECT RANK() OVER (ORDER\n BY \"x\") FROM \"t\""
    ));
}

/// Without HANA: every `agrees` probe runs on DuckDB, every `unsupported` one is Unsupported,
/// and every untagged `agrees` one translates to as many columns as DuckDB returns.
fn check_on_duckdb(probe: &Probe, duck: &duckdb::Connection, catalog: &Catalog) -> Outcome {
    let duck_result = (probe.expect != Expect::Unsupported).then(|| duckdb_rows(duck, probe));
    let pushdown = match translation(probe, catalog) {
        Ok(p) => p,
        Err(outcome) => {
            match &duck_result {
                Some(Err(e)) => return Outcome::Failed(format!("DuckDB: {e}")),
                Some(Ok(d)) => {
                    if let Some(failed) = emptiness(probe, d) {
                        return failed;
                    }
                }
                None => {}
            }
            return outcome;
        }
    };
    match duck_result {
        Some(Ok(duck)) => match emptiness(probe, &duck) {
            Some(failed) => failed,
            None if duck.names.len() != pushdown.columns => Outcome::Failed(format!(
                "DuckDB returns {} columns, the translation {}",
                duck.names.len(),
                pushdown.columns
            )),
            None if probe.expect == Expect::NotAdmitted => Outcome::NotAdmitted(String::new()),
            None => Outcome::Agrees,
        },
        Some(Err(e)) => Outcome::Failed(format!("DuckDB: {e}")),
        None => unreachable!("only agrees probes are translated"),
    }
}

/// A failure when the DuckDB truth's emptiness is not the probe's `rows`.
fn emptiness<T, Ty>(probe: &Probe, duck: &Rows<T, Ty>) -> Option<Outcome> {
    let actual = if duck.rows.is_empty() {
        Emptiness::Empty
    } else {
        Emptiness::Nonempty
    };
    (actual != probe.rows).then(|| {
        Outcome::Failed(format!(
            "the DuckDB truth is {actual:?}, the probe says {:?}",
            probe.rows
        ))
    })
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
    let outcome = compare_on_hana(probe, &pushdown, duck, hana);
    if probe.expect != Expect::NotAdmitted {
        return outcome;
    }
    // trex runs it on DuckDB; whether HANA would agree is reported only.
    Outcome::NotAdmitted(match outcome {
        Outcome::Agrees => "HANA would agree".to_string(),
        Outcome::Failed(why) | Outcome::HanaError(why) => format!(
            "HANA would not agree: {}",
            why.lines().next().unwrap_or_default()
        ),
        Outcome::Unsupported | Outcome::NotAdmitted(_) => String::new(),
    })
}

/// The probe's rows on DuckDB and its translation's on HANA, compared.
fn compare_on_hana(
    probe: &Probe,
    pushdown: &PushdownSql,
    duck: &duckdb::Connection,
    hana: &hdbconnect::Connection,
) -> Outcome {
    let conn = duck;
    let duck = match duckdb_rows(duck, probe) {
        Ok(r) => r,
        Err(e) => return Outcome::Failed(format!("DuckDB: {e}")),
    };
    if let Some(failed) = emptiness(probe, &duck) {
        return failed;
    }
    let hana = match hana_rows(hana, pushdown, &probe.params) {
        Ok(r) => r,
        Err(e) => {
            return match &probe.error {
                Some(expected) if e.contains(expected.as_str()) => Outcome::HanaError(e),
                Some(expected) => {
                    Outcome::Failed(format!("HANA error {e:?}, not the probe's {expected:?}"))
                }
                None => Outcome::Failed(format!("HANA: {e}\n    HANA SQL: {}", pushdown.sql)),
            };
        }
    };
    if probe.expect == Expect::HanaError {
        return Outcome::Failed(format!(
            "expected a HANA error, HANA returned {} rows",
            hana.rows.len()
        ));
    }
    let mut hana = hana;
    if let Err(e) = outer_decimal_cast(conn, &mut hana, &duck.types) {
        return Outcome::Failed(e);
    }
    // trex names the columns c1 … cN by DuckDB's DESCRIBE, by position.
    let positional: Vec<String> = (1..=pushdown.columns).map(|i| format!("c{i}")).collect();
    if hana.names != positional || duck.names.len() != pushdown.columns {
        return Outcome::Failed(format!(
            "columns: DuckDB {:?}, HANA {:?}, translation {}\n    HANA SQL: {}",
            duck.names, hana.names, pushdown.columns, pushdown.sql
        ));
    }
    let types: Vec<String> = duck
        .types
        .iter()
        .zip(&hana.types)
        .zip(&duck.names)
        .filter(|((d, h), _)| !cast_removes(**h, d))
        .map(|((d, h), n)| format!("{n}: DuckDB {d}, HANA {h:?} as {}", trex_type(*h)))
        .collect();
    if !types.is_empty() {
        return Outcome::Failed(format!(
            "column types: {}\n    HANA SQL: {}",
            types.join("; "),
            pushdown.sql
        ));
    }
    let cells = |approximate: bool| {
        let mut kinds: Vec<Option<Kind>> = vec![None; duck.names.len()];
        let mut duck_cells: Vec<Vec<Cell>> = duck
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let (kind, cell) = duck_cell(v, approximate);
                        if kinds[i].is_none() {
                            kinds[i] = kind;
                        }
                        cell
                    })
                    .collect()
            })
            .collect();
        let mut hana_cells: Vec<Vec<Cell>> = hana
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .zip(&hana.types)
                    .zip(&kinds)
                    .map(|((v, t), kind)| hana_cell(&trex_value(v, *t), *kind, approximate))
                    .collect()
            })
            .collect();
        if !probe.ordered {
            duck_cells.sort();
            hana_cells.sort();
        }
        (duck_cells, hana_cells)
    };
    let (duck_cells, hana_cells) = cells(probe.approx);
    if duck_cells == hana_cells {
        return Outcome::Agrees;
    }
    let approximately = !probe.approx && {
        let (d, h) = cells(true);
        d == h
    };
    let what = if probe.approx {
        "rows differ even to 13 significant digits"
    } else if approximately {
        "rows agree only to 13 significant digits (bit-exact by default; `approx` is a ruling)"
    } else {
        "rows differ"
    };
    // The rows of a probe with parameters may hold their values: only their number is shown.
    let rows = if probe.params.is_empty() {
        format!(
            "differing rows (DuckDB | HANA):\n{}",
            differing(&duck_cells, &hana_cells)
        )
    } else {
        format!(
            "{} DuckDB rows, {} HANA rows (values withheld: the probe has parameters)",
            duck_cells.len(),
            hana_cells.len()
        )
    };
    Outcome::Failed(format!(
        "{what}{}\n    HANA SQL: {}\n    {rows}",
        if probe.ordered { " (in order)" } else { "" },
        pushdown.sql,
    ))
}

/// The rows that differ, side by side (by position), at most a dozen.
fn differing(duck: &[Vec<Cell>], hana: &[Vec<Cell>]) -> String {
    const MAX: usize = 12;
    let row = |r: Option<&Vec<Cell>>| match r {
        Some(r) => format!(
            "({})",
            r.iter().map(Cell::to_string).collect::<Vec<_>>().join(", ")
        ),
        None => "(no row)".to_string(),
    };
    let mut out = String::new();
    let mut shown = 0;
    for i in 0..duck.len().max(hana.len()) {
        let (d, h) = (duck.get(i), hana.get(i));
        if d != h {
            if shown == MAX {
                out.push_str("      …\n");
                break;
            }
            let _ = writeln!(out, "      {} | {}", row(d), row(h));
            shown += 1;
        }
    }
    out
}

/// Prints every outcome (and appends a table to `DUCKDB_TO_HANA_SUMMARY`), then fails on any
/// failed probe.
fn report(title: &str, outcomes: &[(&Probe, Outcome)]) {
    let count = |f: fn(&Outcome) -> bool| outcomes.iter().filter(|(_, o)| f(o)).count();
    let agrees = count(|o| matches!(o, Outcome::Agrees));
    let unsupported = count(|o| matches!(o, Outcome::Unsupported));
    let failed = count(|o| matches!(o, Outcome::Failed(_)));
    let hana_errors = count(|o| matches!(o, Outcome::HanaError(_)));
    let not_admitted = count(|o| matches!(o, Outcome::NotAdmitted(_)));
    let headline = format!(
        "{title}: {} probes, {agrees} agree, {unsupported} unsupported as expected, \
         {hana_errors} HANA error as expected, {not_admitted} not admitted as expected, \
         {failed} failed",
        outcomes.len()
    );
    let mut text = format!("{headline}\n");
    let mut summary = format!("## {headline}\n\n| probe | outcome |\n|---|---|\n");
    for (probe, outcome) in outcomes {
        let (word, detail) = match outcome {
            Outcome::Agrees => ("agrees", ""),
            Outcome::Unsupported => ("unsupported", ""),
            Outcome::HanaError(why) => ("hana-error", why.as_str()),
            Outcome::NotAdmitted(why) => ("not-admitted", why.as_str()),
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

/// The translation of every probe, pinned byte for byte (never a parameter value): each later
/// refactor must leave `fixtures/duckdb_to_hana/snapshot.txt` unchanged. Re-bless with
/// `SNAPSHOT_BLESS=1` and review the diff.
#[test]
fn probe_translations_snapshot() {
    let duck = duckdb_seeded();
    let catalog = Catalog::like_hana(&duck);
    let mut text = String::new();
    for probe in probes() {
        writeln!(text, "== {}", probe.id).unwrap();
        match translate(&probe, &catalog) {
            Ok(p) => {
                writeln!(text, "{}", p.sql).unwrap();
                let params: Vec<String> = p
                    .params
                    .iter()
                    .map(|r| format!("{:?}/{}/{}", r.param_type, r.used, r.ascii))
                    .collect();
                writeln!(
                    text,
                    "columns={} binds={:?} params=[{}]",
                    p.columns,
                    p.binds,
                    params.join(", ")
                )
                .unwrap();
            }
            Err(e) => writeln!(text, "error: {e}").unwrap(),
        }
    }
    let path = fixture("snapshot.txt");
    if std::env::var_os("SNAPSHOT_BLESS").is_some() {
        std::fs::write(&path, &text).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_else(|_| {
        panic!("{path:?} is missing: bless it with SNAPSHOT_BLESS=1 and review the file")
    });
    if text != expected {
        let now: Vec<&str> = text.split("\n== ").collect();
        let then: Vec<&str> = expected.split("\n== ").collect();
        let first = now
            .iter()
            .zip(then.iter())
            .find(|(a, b)| a != b)
            .map(|(a, _)| {
                a.lines()
                    .next()
                    .unwrap_or("")
                    .trim_start_matches("== ")
                    .to_string()
            })
            .unwrap_or_else(|| "(probes added or removed)".to_string());
        panic!(
            "the DuckDB to HANA translations differ from {path:?}; first differing probe: \
             {first} ({} probes now, {} in the snapshot); re-bless with SNAPSHOT_BLESS=1 if \
             intended",
            now.len(),
            then.len()
        );
    }
}

/// trex reads HANA `DATE`, `SECONDDATE` and `TIMESTAMP` columns as `VARCHAR` text. A
/// `TIMESTAMP` literal compared with such a column (the corpus's inlined `time` parameter,
/// `d >= CAST(CAST('2000-01-01 00:00:00' AS TIMESTAMP) AS DATE)`) is not converted by DuckDB:
/// it fails to bind. There is no DuckDB result for a pushdown to equal, so the translation keeps
/// declining the `TIMESTAMP` literal (probes `timestamp-literal-*`).
#[test]
fn duckdb_does_not_compare_temporal_text_with_a_timestamp() {
    let duck = duckdb_seeded();
    for sql in [
        "SELECT id FROM h.probe.events WHERE ts >= CAST('2000-01-01 00:00:00' AS TIMESTAMP)",
        "SELECT id FROM h.probe.events WHERE ts >= TIMESTAMP '2000-01-01 00:00:00'",
        "SELECT id FROM h.probe.events WHERE d >= CAST(CAST('2000-01-01 00:00:00' AS TIMESTAMP) AS DATE)",
        "SELECT id FROM h.probe.events WHERE d >= DATE '2000-01-01'",
    ] {
        match duckdb_rows_of(&duck, sql, &[]) {
            Ok(rows) => panic!("{sql}: DuckDB returned {} rows", rows.rows.len()),
            Err(e) => assert!(
                e.contains("Binder Error") && e.contains("VARCHAR"),
                "{sql}: {e}"
            ),
        }
    }
}

/// How the bundled DuckDB (the truth of the probes) reads a name of `ORDER BY`, `GROUP BY` and
/// `HAVING` that is a select-list alias, as `duckdb_to_hana.rs` ("Select-list aliases")
/// translates it; the probes `alias-*` check the translation against it on HANA. A change here
/// changes that section.
#[test]
fn duckdb_reads_select_list_aliases() {
    let duck = duckdb::Connection::open_in_memory().unwrap();
    duck.execute_batch(
        "CREATE TABLE t (a INTEGER, b INTEGER); \
         INSERT INTO t VALUES (1, 10), (2, 10), (3, 20);",
    )
    .unwrap();
    // Column `i` of each row, in order.
    let column = |sql: &str, i: usize| -> Vec<i64> {
        let mut stmt = duck.prepare(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
        stmt.query_map([], |r| r.get::<_, i64>(i))
            .and_then(|rows| rows.collect())
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
    };
    let cases: [(&str, &str, usize, &[i64]); 10] = [
        (
            "a bare ORDER BY name: the alias before the column",
            "SELECT -a AS b FROM t ORDER BY b",
            0,
            &[-3, -2, -1],
        ),
        (
            "the name in an ORDER BY expression: the column",
            "SELECT -a AS b FROM t ORDER BY b + 0, a",
            0,
            &[-1, -2, -3],
        ),
        (
            "a bare GROUP BY name: the column before the alias",
            "SELECT b * 0 AS b, count(*) AS n FROM t GROUP BY b ORDER BY n",
            1,
            &[1, 2],
        ),
        (
            "a bare GROUP BY name no table has: the alias",
            "SELECT a * 0 AS z, count(*) AS n FROM t GROUP BY z",
            1,
            &[3],
        ),
        (
            "HAVING: a grouped column before the alias",
            "SELECT b * 0 AS b, count(*) AS n FROM t GROUP BY b HAVING b > 15",
            1,
            &[1],
        ),
        (
            "HAVING: the alias where the column is not grouped",
            "SELECT b AS a, count(*) AS n FROM t GROUP BY b HAVING a > 15",
            1,
            &[1],
        ),
        (
            "a bare ORDER BY name in a derived table with LIMIT: the alias",
            "SELECT x.a FROM (SELECT -a AS a FROM t ORDER BY a LIMIT 2) AS x ORDER BY x.a",
            0,
            &[-3, -2],
        ),
        (
            "a parenthesised ORDER BY name: as the bare name, the alias",
            "SELECT -a AS a FROM t ORDER BY (a)",
            0,
            &[-3, -2, -1],
        ),
        (
            "ORDER BY a name of * and of an alias: the alias",
            "SELECT *, -a AS a FROM t ORDER BY a",
            2,
            &[-3, -2, -1],
        ),
        (
            "no ORDER BY over a derived table with one: its order (see \"Inner order\")",
            "SELECT x.v FROM (SELECT -a AS v FROM t ORDER BY v) AS x WHERE x.v < 0",
            0,
            &[-3, -2, -1],
        ),
    ];
    for (what, sql, i, expected) in cases {
        assert_eq!(column(sql, i), expected, "{what}: {sql}");
    }
    let Err(err) = duck.prepare("SELECT a * 0 AS b, count(*) FROM t GROUP BY b") else {
        panic!("a bare GROUP BY name that is a column: the column, so a is not grouped");
    };
    assert!(err.to_string().contains("GROUP BY"), "{err}");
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

/// The schema of [`hana_behaviour`], apart from the probes' (the tests run in parallel).
const FINDINGS_SCHEMA: &str = "PROBE_FINDINGS";

/// Long DECIMAL(38,20) values (more than 17 significant digits) for [`hana_behaviour`].
const LONG_DECIMALS: &[&str] = &[
    "1.23456789012345678901",
    "0.10000000000000000001",
    "0.33333333333333333333",
    "0.66666666666666666667",
    "-3.14159265358979323846",
    "2.71828182845904523536",
    "123456789012345678.9",
    "999999999999999999.99999999999999999999",
    "0.00000000000000000001",
    "9007199254740993.00000000000000000001",
    "1.00000000000000011102",
    "1.00000000000000011103",
    "-0.12345678901234567890",
    "42.42424242424242424242",
];

/// The value of the documented example (`duckdb_to_hana.rs`, "Errors") among [`LONG_DECIMALS`]:
/// `9007199254740992` by HANA's `CAST(… AS DOUBLE)`, `9007199254740994` by hdbconnect (trex's
/// scan).
const DECIMAL_EXAMPLE: &str = "9007199254740993.00000000000000000001";

/// A `DECIMAL(38,20)` value of [`LONG_DECIMALS`] as HANA's `CAST(… AS DOUBLE)`, hdbconnect's
/// DECIMAL to f64 (trex's scan), DuckDB's own `CAST(DECIMAL(38,20) AS DOUBLE)`, and a correctly
/// rounded parse of its text give it.
struct DecimalAsDouble {
    text: String,
    hana_cast: f64,
    hdbconnect: f64,
    duckdb_cast: f64,
    correctly_rounded: f64,
}

/// Texts that UTF-8 (code point) order and UTF-16 code unit order sort differently: U+E000 to
/// U+FFFF against characters past U+FFFF (the probe seed's `texts` holds them too).
const TEXT_ORDER: [&str; 4] = ["\u{FF5E}", "\u{1F600}", "\u{E000}z", "\u{10000}z"];

/// What [`hana_behaviour`] asserts.
struct Behaviour {
    /// The length of `A || B`, two NVARCHAR(5000) of 3000 characters.
    concat_chars: usize,
    /// The length of `REPLACE(A, 'a', 'aaaa')`, an NVARCHAR(5000) of 3000 `a`.
    replace_chars: usize,
    /// [`TEXT_ORDER`] in HANA's `ORDER BY` of an `NVARCHAR` column.
    hana_text_order: Vec<String>,
    /// [`TEXT_ORDER`] in DuckDB's `ORDER BY` of a `VARCHAR` column.
    duckdb_text_order: Vec<String>,
    decimals: Vec<DecimalAsDouble>,
}

/// HANA's behaviour that rulings rest on, asserted: a change fails the test, so the ruling is
/// looked at again.
///
/// - Ruling N: HANA's `CAST(DECIMAL AS DOUBLE)` is not hdbconnect's DECIMAL to f64, which trex's
///   scan uses: they differ on at least one of [`LONG_DECIMALS`], on [`DECIMAL_EXAMPLE`] as
///   documented, where hdbconnect is correctly rounded. So a `DECIMAL` that reaches an output
///   column unchanged is returned uncast, for trex's scan to convert.
/// - Text order (I2): HANA orders `NVARCHAR` by UTF-16 code units, DuckDB `VARCHAR` by code
///   points, so they sort [`TEXT_ORDER`] differently, and the translation never orders text
///   (`sortable` in `duckdb_to_hana.rs`). Should HANA ever order as DuckDB does, text ordering
///   can be pushed down again.
/// - Ruling O: `||` and `REPLACE` with results past 5000 characters, from `NVARCHAR(5000)`
///   columns, neither fail nor truncate on HANA: the whole string comes back. Both stay declined
///   until trex's handling of such values is checked; a change here changes that question.
///
/// Every step must succeed; the schema is dropped either way.
#[test]
#[ignore = "needs HANA_TEST_URL; run with --include-ignored"]
fn hana_behaviour() {
    let hana = hana_connect();
    let found = hana_findings(&hana);
    let _ = hana.statement(format!("DROP SCHEMA {FINDINGS_SCHEMA} CASCADE"));
    let found = found.unwrap_or_else(|e| panic!("HANA behaviour: {e}"));

    let mut out = String::from("## HANA behaviour (asserted)\n\n");
    let _ = writeln!(
        out,
        "- `A || B`, two NVARCHAR(5000) of 3000 characters: {} characters",
        found.concat_chars
    );
    let _ = writeln!(
        out,
        "- `REPLACE(A, 'a', 'aaaa')`, NVARCHAR(5000) of 3000 characters: {} characters",
        found.replace_chars
    );
    let escaped = |v: &[String]| -> Vec<String> {
        v.iter().map(|t| t.escape_unicode().to_string()).collect()
    };
    let _ = writeln!(
        out,
        "- `ORDER BY` of text: HANA {:?}, DuckDB {:?}",
        escaped(&found.hana_text_order),
        escaped(&found.duckdb_text_order)
    );
    let differ: Vec<&DecimalAsDouble> = found
        .decimals
        .iter()
        .filter(|d| d.hana_cast.to_bits() != d.hdbconnect.to_bits())
        .collect();
    let _ = writeln!(
        out,
        "- `CAST(DECIMAL(38,20) AS DOUBLE)` on HANA differs from hdbconnect's DECIMAL to f64 on \
         {} of {} values",
        differ.len(),
        found.decimals.len()
    );
    for d in &found.decimals {
        let _ = writeln!(
            out,
            "  - {}: HANA CAST {:?}, hdbconnect {:?}, DuckDB CAST {:?}, correctly rounded {:?}",
            d.text, d.hana_cast, d.hdbconnect, d.duckdb_cast, d.correctly_rounded
        );
    }
    println!("{out}");
    if let Ok(path) = std::env::var("DUCKDB_TO_HANA_SUMMARY") {
        use std::io::Write as _;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap_or_else(|e| panic!("{path}: {e}"));
        f.write_all(out.as_bytes()).unwrap();
        f.write_all(b"\n").unwrap();
    }

    assert_eq!(
        found.duckdb_text_order,
        ["\u{E000}z", "\u{FF5E}", "\u{10000}z", "\u{1F600}"],
        "DuckDB's text order (code points)"
    );
    assert_eq!(
        found.hana_text_order,
        ["\u{10000}z", "\u{1F600}", "\u{E000}z", "\u{FF5E}"],
        "HANA's text order (UTF-16 code units): if HANA orders as DuckDB, text order may be \
         pushed down again"
    );
    assert_eq!(
        found.concat_chars, 6000,
        "Ruling O: `||` past 5000 characters"
    );
    assert_eq!(
        found.replace_chars, 12000,
        "Ruling O: REPLACE past 5000 characters"
    );
    assert_eq!(found.decimals.len(), LONG_DECIMALS.len());
    assert!(
        !differ.is_empty(),
        "Ruling N: HANA's CAST(DECIMAL AS DOUBLE) now equals hdbconnect's on every value"
    );
    let example = found
        .decimals
        .iter()
        .find(|d| d.text == DECIMAL_EXAMPLE)
        .unwrap_or_else(|| panic!("{DECIMAL_EXAMPLE} not read back"));
    let two_53 = 2f64.powi(53);
    assert_eq!(
        (example.hana_cast.to_bits(), example.hdbconnect.to_bits()),
        (two_53.to_bits(), (two_53 + 2.0).to_bits()),
        "Ruling N: the documented example (HANA {:?}, hdbconnect {:?})",
        example.hana_cast,
        example.hdbconnect
    );
    assert_eq!(
        example.hdbconnect.to_bits(),
        example.correctly_rounded.to_bits(),
        "hdbconnect's DECIMAL to f64 is correctly rounded on the documented example"
    );
}

/// The length in characters of the one value of HANA `sql`.
fn hana_text_length(hana: &hdbconnect::Connection, sql: &str) -> Result<usize, String> {
    let rs = hana
        .query(sql)
        .map_err(|e| format!("{sql}: {}", hana_error(&e)))?;
    let mut row = match rs.into_iter().next() {
        Some(Ok(row)) => row,
        Some(Err(e)) => return Err(format!("{sql}: {}", hana_error(&e))),
        None => return Err(format!("{sql}: no row")),
    };
    match row.next_value() {
        Some(HdbValue::STRING(s)) => Ok(s.chars().count()),
        other => Err(format!("{sql}: {other:?}, not a string")),
    }
}

/// The values [`hana_behaviour`] asserts; an error stops it.
fn hana_findings(hana: &hdbconnect::Connection) -> Result<Behaviour, String> {
    let run = |sql: &str| -> Result<(), String> {
        hana.statement(sql)
            .map(|_| ())
            .map_err(|e| format!("{}: {sql:.80}", hana_error(&e)))
    };
    let _ = hana.statement(format!("DROP SCHEMA {FINDINGS_SCHEMA} CASCADE"));
    run(&format!("CREATE SCHEMA {FINDINGS_SCHEMA}"))?;
    run(&format!("SET SCHEMA {FINDINGS_SCHEMA}"))?;

    run("CREATE COLUMN TABLE LONGTEXT (A NVARCHAR(5000), B NVARCHAR(5000))")?;
    run(&format!(
        "INSERT INTO LONGTEXT VALUES ('{}', '{}')",
        "a".repeat(3000),
        "b".repeat(3000)
    ))?;
    let concat_chars = hana_text_length(hana, "SELECT A || B FROM LONGTEXT")?;
    let replace_chars = hana_text_length(hana, "SELECT REPLACE(A, 'a', 'aaaa') FROM LONGTEXT")?;

    run("CREATE COLUMN TABLE TEXTORDER (S NVARCHAR(10))")?;
    for t in TEXT_ORDER {
        run(&format!("INSERT INTO TEXTORDER VALUES ('{t}')"))?;
    }
    let rs = hana
        .query("SELECT S FROM TEXTORDER ORDER BY S")
        .map_err(|e| hana_error(&e))?;
    let mut hana_text_order = Vec::new();
    for row in rs {
        let mut row = row.map_err(|e| hana_error(&e))?;
        match row.next_value() {
            Some(HdbValue::STRING(t)) => hana_text_order.push(t),
            other => return Err(format!("TEXTORDER: {other:?}")),
        }
    }
    let duck = duckdb::Connection::open_in_memory().map_err(|e| e.to_string())?;
    let values: Vec<String> = TEXT_ORDER.iter().map(|t| format!("('{t}')")).collect();
    let mut stmt = duck
        .prepare(&format!(
            "SELECT s FROM (VALUES {}) AS v(s) ORDER BY s",
            values.join(", ")
        ))
        .map_err(|e| e.to_string())?;
    let duckdb_text_order: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .and_then(|rows| rows.collect())
        .map_err(|e| e.to_string())?;
    drop(stmt);

    run("CREATE COLUMN TABLE DECS (ID INTEGER, X DECIMAL(38,20))")?;
    for (i, x) in LONG_DECIMALS.iter().enumerate() {
        run(&format!("INSERT INTO DECS VALUES ({i}, {x})"))?;
    }
    let rs = hana
        .query("SELECT X, CAST(X AS DOUBLE) FROM DECS ORDER BY ID")
        .map_err(|e| hana_error(&e))?;
    let mut decimals = Vec::new();
    for row in rs {
        let mut row = row.map_err(|e| hana_error(&e))?;
        let (Some(x), Some(cast)) = (row.next_value(), row.next_value()) else {
            return Err("DECS: two columns expected".to_string());
        };
        let (HdbValue::DECIMAL(d), HdbValue::DOUBLE(hana_cast)) = (&x, &cast) else {
            return Err(format!("DECS: {x:?}, {cast:?}"));
        };
        let text = d.to_plain_string();
        let correctly_rounded: f64 = text.parse().map_err(|e| format!("{text}: {e}"))?;
        let hdbconnect: f64 = x.clone().try_into().map_err(|e| hana_error(&e))?;
        let duckdb_cast: f64 = duck
            .query_row(
                &format!("SELECT CAST(CAST('{text}' AS DECIMAL(38,20)) AS DOUBLE)"),
                [],
                |r| r.get(0),
            )
            .map_err(|e| format!("DuckDB CAST of {text}: {e}"))?;
        decimals.push(DecimalAsDouble {
            text: exact(&text),
            hana_cast: *hana_cast,
            hdbconnect,
            duckdb_cast,
            correctly_rounded,
        });
    }
    Ok(Behaviour {
        concat_chars,
        replace_chars,
        hana_text_order,
        duckdb_text_order,
        decimals,
    })
}

#[test]
fn normal_forms() {
    assert_eq!(
        normalize_hana_timestamp("2024-01-15T12:34:56.7890000"),
        "2024-01-15 12:34:56.789"
    );
    assert_eq!(
        normalize_hana_timestamp("2024-01-15T12:34:56.0000000"),
        "2024-01-15 12:34:56"
    );
    assert_eq!(normalize_hana_timestamp("2024-01-15"), "2024-01-15");
    assert!(cast_removes(TypeId::INT, "HUGEINT"));
    assert!(cast_removes(TypeId::FIXED8, "DOUBLE"));
    assert!(cast_removes(TypeId::DAYDATE, "VARCHAR"));
    assert!(cast_removes(TypeId::DAYDATE, "DATE"));
    assert!(!cast_removes(TypeId::DOUBLE, "BIGINT"));
    assert!(cast_removes(TypeId::INT, "SMALLINT"));
    assert!(cast_removes(TypeId::TINYINT, "SMALLINT"));
    assert!(!cast_removes(TypeId::REAL, "INTEGER"));
    assert_eq!(
        duckdb_spelling(
            "CREATE COLUMN TABLE t (a TINYINT, b SECONDDATE, c SMALLDECIMAL, \"TINYINT\" INTEGER)"
        ),
        "CREATE TABLE t (a UTINYINT, b TIMESTAMP_S, c DECIMAL(16,6), \"TINYINT\" INTEGER)"
    );
    assert_eq!(
        duckdb_spelling("INSERT INTO t VALUES ('TINYINT')"),
        "INSERT INTO t VALUES ('TINYINT')"
    );
    assert!(!cast_removes(TypeId::NVARCHAR, "DATE"));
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
