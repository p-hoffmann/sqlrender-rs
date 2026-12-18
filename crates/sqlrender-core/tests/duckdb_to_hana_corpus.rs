//! The HANA corpus (fixtures/hana/corpus.jsonl) round-tripped through DuckDB and back:
//! every `SELECT` HANA runs is translated HANA → DuckDB (`translate_from`, as D2E does), then
//! DuckDB → HANA ([`translate_duckdb_to_hana`], as trex pushes a DuckDB query down to HANA), and
//! where both translate, the original and the round trip run on HANA Express over the Eunomia
//! CDM and must return the same rows.
//!
//! ## The DuckDB statement
//!
//! The DuckDB translation names the CDM `cdm.person`, `vocab.concept`, `results.cohort`. trex
//! names the tables of an attached HANA database `<alias>.<schema>.<table>`, and the pushdown
//! takes no default schema (only three-part names), so every schema-qualified table of the
//! DuckDB statement gets catalog [`ALIAS`] (`h.cdm.person`), on the AST ([`round_trip_input`]).
//! A one-part name (a `WITH` name, the plugin's temporary table) stays as it is.
//!
//! The corpus statements have parameters; the pushdown takes none. Each `$n` is inlined as a
//! typed literal of the value `fixtures/hana/expected_rows/_meta.json` records for its type
//! (the value HANA ran the original with): text `'1'`, integer `10`, time
//! `TIMESTAMP '2000-01-01 00:00:00'` (DuckDB writes `CAST('2000-01-01 00:00:00' AS TIMESTAMP)`).
//! The original runs with those values bound.
//!
//! ## The catalog
//!
//! [`Catalog`] is HANA's: `SYS.TABLE_COLUMNS` and `SYS.VIEW_COLUMNS` of schemas `CDM`, `VOCAB` and
//! `RESULTS`, as `tools/hana/hana_seed.py` builds them. The seed gives each table two views,
//! `"PERSON"` and `"person"`, each with every column under both cases (`"PERSON_ID"`,
//! `"person_id"`), so D2E's quoted names resolve as on D2E's HANA. DuckDB matches names ignoring
//! case, so trex sees one table with one column per name: the catalog keeps one object per name
//! ignoring case (the upper-case one; the twins have the same rows) and its first column per
//! name (the upper-case one; the twin has the same value).
//!
//! DuckDB's types follow trex's `map_hana_type`: a HANA `DATE` or `TIMESTAMP` column is text
//! on DuckDB, a `DECIMAL` is `DOUBLE`. A statement that computes with dates (most of the
//! corpus) is therefore Unsupported, as it should be.
//!
//! ## Rows
//!
//! Both statements run on HANA, so their values are compared directly, after the mapping trex
//! applies to a result (temporal values as text, decimals as `DOUBLE`): numbers by value (an
//! integral value equal across `INTEGER` and `DOUBLE`, others to 13 significant digits), text
//! exactly. The round trip returns `c1` … `cN`, compared by position. Rows are compared as a
//! sequence when the original's `ORDER BY` determines the order (`expected_rows` says
//! `"ordered": true, "ties": false`), else as a multiset.
//!
//! ## The gate
//!
//! `fixtures/duckdb_to_hana/known_unsupported.toml` lists, per stage (`hana_to_duckdb`,
//! `duckdb_to_hana`) and construct, the statements that do not round-trip. A ratchet: the test
//! fails when a listed statement round-trips (remove it) or an unlisted one does not. A failing
//! run writes the file it would accept to `DUCKDB_TO_HANA_GATE_OUT` and prints it.
//!
//! `corpus_round_trips_on_hana_express` needs `HANA_TEST_URL` and the seeded CDM (db-exec
//! workflow, `hana` job). With `DUCKDB_TO_HANA_SUMMARY` set, the coverage goes to that file.

mod common;
use common::hana_corpus::{error_class, expected, load, meta, translate_row, Row};
use hdbconnect::{HdbValue, TypeId};
use polyglot_sql::expressions::{Identifier, Literal};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{Dialect, DialectType, Expression};
use sqlrender_core::{
    translate_duckdb_to_hana, HanaCatalog, HanaColumn, HanaTable, PushdownSql, TranslateError,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

/// The DuckDB catalog alias of the HANA database in the round trip.
const ALIAS: &str = "h";
/// The HANA schemas of the seeded CDM (the corpus placeholders' schemas).
const SCHEMAS: [&str; 3] = ["CDM", "VOCAB", "RESULTS"];
/// The stages of the round trip, as `known_unsupported.toml` names them.
const HANA_TO_DUCKDB: &str = "hana_to_duckdb";
const DUCKDB_TO_HANA: &str = "duckdb_to_hana";

fn known_unsupported_path() -> std::path::PathBuf {
    common::fixtures_dir().join("duckdb_to_hana/known_unsupported.toml")
}

/// The corpus statements the gate covers: the `SELECT`s HANA ran (`expected_rows` status ok,
/// with rows, possibly none).
fn selects() -> Vec<Row> {
    load()
        .into_iter()
        .filter(|r| {
            let e = expected(&r.id);
            e["status"] == "ok" && e.get("rows").is_some()
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Round-trip input

/// The value HANA ran a parameter of corpus type `ty` with (`_meta.json` `params`), as a
/// DuckDB literal of that type, and as the text bound to the original.
fn param_value(ty: &str) -> Option<(Expression, String)> {
    let params = &meta()["params"];
    let value = &params[ty];
    match ty {
        "text" => {
            let s = value.as_str()?;
            Some((Expression::string(s), s.to_string()))
        }
        "integer" => {
            let n = value.as_i64()?;
            Some((Expression::number(n), n.to_string()))
        }
        "time" => {
            let s = value.as_str()?;
            Some((
                Expression::Literal(Box::new(Literal::Timestamp(s.to_string()))),
                s.to_string(),
            ))
        }
        _ => None,
    }
}

/// The DuckDB translation of a corpus statement as a trex session would write it: each
/// schema-qualified table in catalog [`ALIAS`], each `$n` the literal of `params[n - 1]`.
fn round_trip_input(duckdb_sql: &str, params: &[String]) -> Result<String, String> {
    let dialect = Dialect::get(DialectType::DuckDB);
    let statements = dialect.parse(duckdb_sql).map_err(|e| e.to_string())?;
    let [statement] = <[Expression; 1]>::try_from(statements)
        .map_err(|s| format!("{} DuckDB statements", s.len()))?;
    let literals: Vec<Option<Expression>> = params
        .iter()
        .map(|p| param_value(p).map(|(e, _)| e))
        .collect();
    let out = transform_all(statement, &|e| {
        Ok(match e {
            Expression::Table(mut t) if t.schema.is_some() && t.catalog.is_none() => {
                t.catalog = Some(Identifier::new(ALIAS));
                Expression::Table(t)
            }
            Expression::Parameter(p) => p
                .index
                .and_then(|i| literals.get((i as usize).checked_sub(1)?).cloned())
                .flatten()
                .unwrap_or_else(|| Expression::Parameter(p)),
            other => other,
        })
    })
    .map_err(|e| e.to_string())?;
    dialect.generate(&out).map_err(|e| e.to_string())
}

/// A corpus statement for HANA as D2E's ground-truth run executed it: the schema placeholders
/// replaced by the schemas `_meta.json` names.
fn hana_original(sql: &str) -> String {
    let mut out = sql.to_string();
    if let Some(schemas) = meta()["schemas"].as_object() {
        for (placeholder, schema) in schemas {
            out = out.replace(placeholder.as_str(), schema.as_str().unwrap_or_default());
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Catalog

/// The seeded CDM as trex's DuckDB sees it: one object per name and one column per name,
/// ignoring case (see the module documentation).
struct Catalog {
    /// Per HANA schema, its objects in name order.
    schemas: BTreeMap<String, Vec<HanaTable>>,
}

impl HanaCatalog for Catalog {
    fn schema(&self, name: &str) -> Option<String> {
        let mut found = self.schemas.keys().filter(|s| s.eq_ignore_ascii_case(name));
        match (found.next(), found.next()) {
            (Some(s), None) => Some(s.clone()),
            _ => None,
        }
    }

    fn table(&self, schema: &str, name: &str) -> Option<HanaTable> {
        let found: Vec<&HanaTable> = self
            .schemas
            .get(schema)?
            .iter()
            .filter(|t| t.name.eq_ignore_ascii_case(name))
            .collect();
        let table = match found.as_slice() {
            [t] => *t,
            // The seed's case twins ("PERSON", "person"): the upper-case one.
            many => *many
                .iter()
                .find(|t| t.name == t.name.to_ascii_uppercase())?,
        };
        let mut seen = BTreeSet::new();
        let columns = table
            .columns
            .iter()
            .filter(|c| seen.insert(c.name.to_ascii_lowercase()))
            .cloned()
            .collect();
        Some(HanaTable {
            name: table.name.clone(),
            columns,
        })
    }
}

impl Catalog {
    fn from_hana(hana: &hdbconnect::Connection) -> Self {
        let schemas = SCHEMAS.map(|s| format!("'{s}'")).join(", ");
        let rs = hana
            .query(format!(
                "SELECT SCHEMA_NAME, TABLE_NAME, COLUMN_NAME, DATA_TYPE_NAME, POSITION FROM ( \
                 SELECT SCHEMA_NAME, TABLE_NAME, COLUMN_NAME, DATA_TYPE_NAME, POSITION \
                 FROM SYS.TABLE_COLUMNS WHERE SCHEMA_NAME IN ({schemas}) UNION ALL \
                 SELECT SCHEMA_NAME, VIEW_NAME, COLUMN_NAME, DATA_TYPE_NAME, POSITION \
                 FROM SYS.VIEW_COLUMNS WHERE SCHEMA_NAME IN ({schemas})) \
                 ORDER BY SCHEMA_NAME, TABLE_NAME, POSITION"
            ))
            .unwrap_or_else(|e| panic!("catalog: {e}"));
        let mut schemas: BTreeMap<String, Vec<HanaTable>> = BTreeMap::new();
        for row in rs {
            let (schema, table, name, data_type, _position): (String, String, String, String, i32) =
                row.and_then(|r| r.try_into())
                    .unwrap_or_else(|e| panic!("catalog row: {e}"));
            let tables = schemas.entry(schema).or_default();
            if tables.last().is_none_or(|t| t.name != table) {
                tables.push(HanaTable {
                    name: table,
                    columns: Vec::new(),
                });
            }
            let t = tables.last_mut().expect("pushed above");
            t.columns.push(HanaColumn { name, data_type });
        }
        Catalog { schemas }
    }
}

// ---------------------------------------------------------------------------------------------
// HANA

fn hana_connection() -> hdbconnect::Connection {
    let url = std::env::var("HANA_TEST_URL").expect("HANA_TEST_URL must be set");
    // ring and aws-lc-rs are both enabled in this test binary, so rustls cannot pick one itself
    // (as in exec_duckdb_to_hana).
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let conn = hdbconnect::Connection::new(url.as_str())
        .unwrap_or_else(|e| panic!("connect to HANA_TEST_URL: {e}"));
    // D2E's ground-truth run executed the corpus in schema CDM.
    conn.statement("SET SCHEMA CDM")
        .unwrap_or_else(|e| panic!("SET SCHEMA CDM: {e}"));
    conn
}

/// A result: its column names, and its rows as [`cell`]s.
struct Rows {
    names: Vec<String>,
    rows: Vec<Vec<String>>,
}

fn rows_of(rs: hdbconnect::ResultSet) -> Result<Rows, String> {
    let metadata = rs.metadata();
    let names = metadata
        .iter()
        .map(|f| f.displayname().to_string())
        .collect();
    let types: Vec<TypeId> = metadata.iter().map(|f| f.type_id()).collect();
    let mut rows = Vec::new();
    for row in rs {
        let row = row.map_err(|e| e.to_string())?;
        rows.push(row.zip(types.iter()).map(|(v, t)| cell(v, *t)).collect());
    }
    Ok(Rows { names, rows })
}

/// The original corpus statement on HANA, with its parameters bound.
fn run_original(hana: &hdbconnect::Connection, row: &Row) -> Result<Rows, String> {
    let sql = hana_original(&row.sql);
    if row.params.is_empty() {
        return rows_of(hana.query(sql.as_str()).map_err(|e| e.to_string())?);
    }
    let values: Vec<String> = row
        .params
        .iter()
        .map(|p| param_value(p).map(|(_, text)| text))
        .collect::<Option<_>>()
        .ok_or("a parameter type without a value in _meta.json")?;
    let mut stmt = hana.prepare(sql.as_str()).map_err(|e| e.to_string())?;
    let response = stmt.execute(&values).map_err(|e| e.to_string())?;
    rows_of(response.into_result_set().map_err(|e| e.to_string())?)
}

/// trex's `normalize_hana_timestamp` (as in exec_duckdb_to_hana): `T` to a space, trailing
/// fractional zeros and a bare `.` dropped.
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

/// A number as compared: integral values (within 2^53) as integers, others to 13 significant
/// digits.
fn number(x: f64) -> String {
    if x.is_finite() && x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0 {
        format!("n:{}", x as i64)
    } else if x.is_finite() {
        format!("n:{x:.12e}")
    } else {
        format!("n:{x}")
    }
}

/// A HANA value as trex delivers it to DuckDB (`map_hana_type`: temporal values as text,
/// decimals as `DOUBLE`), in a form compared by equality.
fn cell(v: HdbValue<'static>, t: TypeId) -> String {
    use HdbValue as H;
    match v {
        H::NULL => "null".to_string(),
        H::TINYINT(n) => format!("n:{n}"),
        H::SMALLINT(n) => format!("n:{n}"),
        H::INT(n) => format!("n:{n}"),
        H::BIGINT(n) if n.unsigned_abs() < (1 << 53) => format!("n:{n}"),
        H::BIGINT(n) => format!("n:{n} (beyond 2^53)"),
        H::DECIMAL(d) => d
            .to_plain_string()
            .parse::<f64>()
            .map_or_else(|_| format!("decimal:{d}"), number),
        H::DOUBLE(x) => number(x),
        H::REAL(x) => number(f64::from(x)),
        H::BOOLEAN(b) => format!("b:{b}"),
        v @ (H::DAYDATE(_) | H::SECONDTIME(_) | H::LONGDATE(_) | H::SECONDDATE(_)) => {
            format!("s:{}", normalize_hana_timestamp(&v.to_string()))
        }
        H::STRING(s) if matches!(t, TypeId::DAYDATE | TypeId::LONGDATE | TypeId::SECONDDATE) => {
            format!("s:{}", normalize_hana_timestamp(&s))
        }
        H::STRING(s) => format!("s:{s}"),
        H::SYNC_NCLOB(l) => l
            .into_string()
            .map_or_else(|e| format!("nclob error: {e}"), |s| format!("s:{s}")),
        H::SYNC_CLOB(l) => l
            .into_string()
            .map_or_else(|e| format!("clob error: {e}"), |s| format!("s:{s}")),
        other => format!("other:{other:?}"),
    }
}

// ---------------------------------------------------------------------------------------------
// Outcomes

#[derive(Debug)]
enum Outcome {
    /// Round-tripped, and HANA returned the same rows for both (how many).
    Agrees(usize),
    /// Does not round-trip: the stage and the construct that stops it.
    Unsupported(&'static str, String),
    Failed(String),
}

/// The construct of a translation error, as `known_unsupported.toml` lists it.
fn construct(e: TranslateError) -> String {
    match e {
        TranslateError::Unsupported { construct, .. } => construct,
        other => format!("error: {}", error_class(&other.to_string())),
    }
}

/// The round trip of `row`: its DuckDB statement and the pushdown, or where it stops.
fn round_trip(row: &Row, catalog: &Catalog) -> Result<PushdownSql, Outcome> {
    let duckdb = translate_row(row, "duckdb")
        .map_err(|construct| Outcome::Unsupported(HANA_TO_DUCKDB, construct))?;
    let input = round_trip_input(&duckdb, &row.params).map_err(|e| {
        Outcome::Unsupported(
            DUCKDB_TO_HANA,
            format!("round-trip input: {}", error_class(&e)),
        )
    })?;
    translate_duckdb_to_hana(&input, ALIAS, None, catalog)
        .map_err(|e| Outcome::Unsupported(DUCKDB_TO_HANA, construct(e)))
}

fn show(rows: &[Vec<String>]) -> String {
    rows.iter()
        .take(3)
        .map(|r| format!("({})", r.join(", ")))
        .collect::<Vec<_>>()
        .join(" ")
}

fn check(row: &Row, hana: &hdbconnect::Connection, catalog: &Catalog) -> Outcome {
    let push = match round_trip(row, catalog) {
        Ok(push) => push,
        Err(outcome) => return outcome,
    };
    let original = match run_original(hana, row) {
        Ok(rows) => rows,
        Err(e) => return Outcome::Failed(format!("the original fails on HANA: {e}")),
    };
    let trip = match hana
        .query(push.sql.as_str())
        .map_err(|e| e.to_string())
        .and_then(rows_of)
    {
        Ok(rows) => rows,
        Err(e) => return Outcome::Failed(format!("the round trip fails on HANA: {e}")),
    };
    let names: Vec<String> = (1..=push.columns).map(|i| format!("c{i}")).collect();
    if trip.names != names {
        return Outcome::Failed(format!(
            "round-trip columns {:?}, expected c1 … c{}",
            trip.names, push.columns
        ));
    }
    if original.names.len() != push.columns {
        return Outcome::Failed(format!(
            "{} columns in the original, {} in the round trip",
            original.names.len(),
            push.columns
        ));
    }
    let e = expected(&row.id);
    let ordered = e["ordered"] == true && e["ties"] == false;
    let (mut a, mut b) = (original.rows, trip.rows);
    if !ordered {
        a.sort();
        b.sort();
    }
    if a != b {
        let first = a.iter().zip(&b).position(|(x, y)| x != y);
        let (fa, fb) = match first {
            Some(i) => (show(&a[i..]), show(&b[i..])),
            None => (
                show(&a[b.len().min(a.len())..]),
                show(&b[a.len().min(b.len())..]),
            ),
        };
        return Outcome::Failed(format!(
            "rows differ ({}): original {} rows, round trip {} rows; first difference: \
             original {fa} / round trip {fb}",
            if ordered { "in order" } else { "as multisets" },
            a.len(),
            b.len()
        ));
    }
    Outcome::Agrees(a.len())
}

// ---------------------------------------------------------------------------------------------
// known_unsupported.toml

/// `known_unsupported.toml`: per stage, id → construct.
fn known_unsupported() -> BTreeMap<String, BTreeMap<String, String>> {
    let path = known_unsupported_path();
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let table: toml::Table = toml::from_str(&text).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let mut out = BTreeMap::new();
    for (stage, constructs) in table {
        assert!(
            stage == HANA_TO_DUCKDB || stage == DUCKDB_TO_HANA,
            "{path:?}: unknown section [{stage}]"
        );
        let constructs = constructs
            .as_table()
            .unwrap_or_else(|| panic!("{path:?}: [{stage}] is not a table"));
        let ids: &mut BTreeMap<String, String> = out.entry(stage.clone()).or_default();
        for (construct, list) in constructs {
            for id in list
                .as_array()
                .unwrap_or_else(|| panic!("{path:?}: [{stage}] {construct:?} is not a list"))
            {
                let id = id
                    .as_str()
                    .unwrap_or_else(|| panic!("{path:?}: [{stage}] {construct:?}: not a string"));
                assert!(
                    ids.insert(id.to_string(), construct.clone()).is_none(),
                    "{path:?}: [{stage}] lists {id} twice"
                );
            }
        }
    }
    out
}

fn toml_str(s: &str) -> String {
    toml::Value::String(s.to_string()).to_string()
}

fn toml_ids(ids: &[&str]) -> String {
    let lines: Vec<String> = ids
        .chunks(8)
        .map(|chunk| {
            let quoted: Vec<String> = chunk.iter().map(|id| toml_str(id)).collect();
            format!("  {},", quoted.join(", "))
        })
        .collect();
    format!("[\n{}\n]", lines.join("\n"))
}

const KNOWN_UNSUPPORTED_HEADER: &str = "\
# HANA corpus SELECTs (fixtures/hana/corpus.jsonl, the statements HANA runs) that do not round-trip
# HANA -> DuckDB -> HANA, per stage and construct (the construct named by the translator's
# Unsupported error). A ratchet: `corpus_round_trips_on_hana_express`
# (tests/duckdb_to_hana_corpus.rs) fails when a listed statement round-trips (remove it) or an
# unlisted one does not. Most of [duckdb_to_hana] is by design: trex reads HANA DATE and
# TIMESTAMP columns as text and DECIMAL as DOUBLE, so date arithmetic and date functions on
# them stay on DuckDB.
";

/// `[stage]` with its constructs and ids, in `known_unsupported.toml` form.
fn toml_section(stage: &str, by_construct: &BTreeMap<&str, Vec<&str>>) -> String {
    let mut out = format!("\n[{stage}]\n");
    for (construct, ids) in by_construct {
        let _ = writeln!(out, "{} = {}", toml_str(construct), toml_ids(ids));
    }
    out
}

/// The outcomes against `known_unsupported.toml`; the problems, the file that would hold, and
/// the coverage report.
fn gate(outcomes: &[(&Row, Outcome)]) -> (Vec<String>, String, String) {
    let known = known_unsupported();
    let ids: BTreeSet<&str> = outcomes.iter().map(|(r, _)| r.id.as_str()).collect();
    let mut problems = Vec::new();
    for (stage, listed) in &known {
        for id in listed.keys().filter(|id| !ids.contains(id.as_str())) {
            problems.push(format!(
                "[{stage}] {id} is not a SELECT HANA runs: remove it"
            ));
        }
    }
    let mut by_stage: BTreeMap<&str, BTreeMap<&str, Vec<&str>>> = BTreeMap::new();
    let (mut agrees, mut nonempty, mut failed) = (0, 0, 0);
    for (row, outcome) in outcomes {
        let id = row.id.as_str();
        let listed = known
            .iter()
            .find_map(|(stage, l)| l.get(id).map(|c| (stage.as_str(), c.as_str())));
        match outcome {
            Outcome::Unsupported(stage, construct) => {
                match listed {
                    Some((s, c)) if s == *stage && c == construct.as_str() => {}
                    Some((s, c)) => problems.push(format!(
                        "{id} stops at [{stage}] {construct:?}, listed under [{s}] {c:?}"
                    )),
                    None => problems.push(format!(
                        "{id} stops at [{stage}] {construct:?} and is not listed"
                    )),
                }
                by_stage
                    .entry(*stage)
                    .or_default()
                    .entry(construct.as_str())
                    .or_default()
                    .push(id);
            }
            Outcome::Agrees(rows) => {
                agrees += 1;
                nonempty += usize::from(*rows > 0);
                if let Some((s, c)) = listed {
                    problems.push(format!("{id} round-trips now: remove it from [{s}] {c:?}"));
                }
            }
            Outcome::Failed(why) => {
                failed += 1;
                problems.push(format!("{id} FAILED: {why}"));
            }
        }
    }
    let mut proposal = KNOWN_UNSUPPORTED_HEADER.to_string();
    for stage in [HANA_TO_DUCKDB, DUCKDB_TO_HANA] {
        if let Some(by_construct) = by_stage.get(stage) {
            proposal.push_str(&toml_section(stage, by_construct));
        }
    }
    let total = outcomes.len();
    let stopped = |stage: &str| -> usize {
        by_stage
            .get(stage)
            .map_or(0, |c| c.values().map(Vec::len).sum())
    };
    let mut report = format!(
        "## HANA corpus round trip (HANA -> DuckDB -> HANA) on HANA Express\n\n\
         {agrees} of {total} SELECTs round-trip with equal rows ({nonempty} of them with rows), \
         {} stop at HANA -> DuckDB, {} at DuckDB -> HANA, {failed} failed.\n",
        stopped(HANA_TO_DUCKDB),
        stopped(DUCKDB_TO_HANA),
    );
    for stage in [HANA_TO_DUCKDB, DUCKDB_TO_HANA] {
        if let Some(by_construct) = by_stage.get(stage) {
            let _ = writeln!(
                report,
                "\n### Stopped at {stage}\n\n| statements | construct |\n|---:|---|"
            );
            let mut rows: Vec<_> = by_construct.iter().collect();
            rows.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(b.0)));
            for (construct, ids) in rows {
                let _ = writeln!(
                    report,
                    "| {} | {} |",
                    ids.len(),
                    construct.replace('|', "\\|")
                );
            }
        }
    }
    let round_tripped: Vec<&str> = outcomes
        .iter()
        .filter(|(_, o)| matches!(o, Outcome::Agrees(_)))
        .map(|(r, _)| r.id.as_str())
        .collect();
    if !round_tripped.is_empty() {
        let _ = writeln!(report, "\nRound-tripped: {}", round_tripped.join(", "));
    }
    (problems, proposal, report)
}

// ---------------------------------------------------------------------------------------------
// Tests

/// The input to the pushdown: tables in the catalog alias, parameters as literals, on the AST.
#[test]
fn round_trip_input_qualifies_tables_and_inlines_parameters() {
    let got = round_trip_input(
        "WITH w AS (SELECT p.person_id FROM \"cdm\".person AS p JOIN vocab.\"CONCEPT\" AS c \
         ON c.concept_id = p.gender_concept_id WHERE c.concept_name = $1 \
         AND p.birth_datetime >= CAST($3 AS DATE)) SELECT * FROM w LIMIT $2",
        &["text".into(), "integer".into(), "time".into()],
    )
    .unwrap();
    for part in [
        "FROM h.\"cdm\".person AS p",
        "JOIN h.vocab.\"CONCEPT\" AS c",
        "c.concept_name = '1'",
        "CAST(CAST('2000-01-01 00:00:00' AS TIMESTAMP) AS DATE)",
        "FROM w LIMIT 10",
    ] {
        assert!(got.contains(part), "{part:?} not in {got}");
    }
    assert!(!got.contains('$'), "{got}");
    // A one-part name (a WITH name, a temporary table) and a parameter without a type stay.
    let got = round_trip_input(
        "SELECT * FROM \"#MRI_PLUGIN_abc123\" WHERE x = $2",
        &["text".into()],
    )
    .unwrap();
    assert!(got.contains("FROM \"#MRI_PLUGIN_abc123\" WHERE"), "{got}");
    assert!(got.contains("$2"), "{got}");
}

/// `known_unsupported.toml` parses, names each statement once, and only SELECTs HANA runs.
#[test]
fn known_unsupported_is_well_formed() {
    let ids: BTreeSet<String> = selects().into_iter().map(|r| r.id).collect();
    let mut seen = BTreeSet::new();
    for (stage, listed) in known_unsupported() {
        for id in listed.keys() {
            assert!(ids.contains(id), "[{stage}] {id} is not a SELECT HANA runs");
            assert!(seen.insert(id.clone()), "{id} is listed in two stages");
        }
    }
}

#[test]
#[ignore = "needs HANA_TEST_URL and the Eunomia CDM (tools/hana/hana_seed.py); run with --include-ignored"]
fn corpus_round_trips_on_hana_express() {
    let hana = hana_connection();
    let catalog = Catalog::from_hana(&hana);
    for schema in SCHEMAS {
        assert!(
            catalog.schemas.get(schema).is_some_and(|t| !t.is_empty()),
            "no tables in HANA schema {schema}: seed the CDM with tools/hana/hana_seed.py"
        );
    }
    let rows = selects();
    let outcomes: Vec<(&Row, Outcome)> = rows
        .iter()
        .map(|r| (r, check(r, &hana, &catalog)))
        .collect();
    for (row, outcome) in &outcomes {
        match outcome {
            Outcome::Agrees(n) => println!("  agrees      {}  {n} rows", row.id),
            Outcome::Unsupported(stage, c) => println!("  unsupported {}  [{stage}] {c}", row.id),
            Outcome::Failed(why) => println!("  FAILED      {}  {why}", row.id),
        }
    }
    let (problems, proposal, report) = gate(&outcomes);
    println!("{report}");
    if let Ok(path) = std::env::var("DUCKDB_TO_HANA_SUMMARY") {
        use std::io::Write as _;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap_or_else(|e| panic!("{path}: {e}"));
        f.write_all(report.as_bytes()).unwrap();
        f.write_all(b"\n").unwrap();
    }
    if !problems.is_empty() {
        if let Some(dir) = std::env::var_os("DUCKDB_TO_HANA_GATE_OUT") {
            let path = std::path::Path::new(&dir).join("known_unsupported.toml");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&path, &proposal).unwrap_or_else(|e| panic!("write {path:?}: {e}"));
        }
        println!("known_unsupported.toml that would hold:\n{proposal}");
    }
    let shown = problems.len().min(200);
    assert!(
        problems.is_empty(),
        "{} round-trip gate violations (first {shown}):\n{}",
        problems.len(),
        problems[..shown].join("\n")
    );
}
