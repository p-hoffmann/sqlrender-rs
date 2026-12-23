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
//! The corpus statements have parameters, of the corpus types `text`, `integer` and `time`. A
//! text or integer `$n` stays a parameter, of DuckDB type `VARCHAR` or `INTEGER`
//! ([`translate_duckdb_to_hana_with_params`]), and the round trip runs on HANA with each `?`
//! bound to the value `fixtures/hana/expected_rows/_meta.json` records for its type (the value
//! HANA ran the original with: text `'1'`, integer `10`), as trex binds it (a string, an
//! integer), where [`PushdownSql::admits`] admits it. A `time` `$n` is inlined as the typed
//! literal `TIMESTAMP '2000-01-01 00:00:00'` (DuckDB writes `CAST('2000-01-01 00:00:00' AS
//! TIMESTAMP)`): the pushdown takes no `TIMESTAMP` parameter. The original runs with the values
//! bound. trex passes the parameter types DuckDB binds; the corpus types stand in for them here
//! (DuckDB would bind `x = $1` of an integer column `x` as `INTEGER`, where the corpus says
//! `text`).
//!
//! ## The catalog
//!
//! [`Catalog`] is HANA's: `SYS.TABLE_COLUMNS` and `SYS.VIEW_COLUMNS` of schemas `CDM`, `VOCAB` and
//! `RESULTS`, as `tools/hana/hana_seed.py` builds them, under the rewriter's contract: a name
//! that matches more than one object ignoring case is `None`, so the statement declines, as it
//! would in trex. The seed gives each table two views, `"PERSON"` and `"person"`, each with
//! every column under both cases (`"PERSON_ID"`, `"person_id"`), so D2E's quoted names resolve
//! as on D2E's HANA; DuckDB matches names ignoring case, so these names are ambiguous.
//!
//! The report measures what that costs ([`ambiguity`]): for each statement that declines at a
//! case-ambiguous name, whether it translates with every twin collapsed as trex resolves case
//! twins (the first match ignoring case in the catalog's listing order: the upper-case twin; the
//! twins hold the same rows and values), and which names it needs resolved. Those statements are
//! compared on HANA too, and gated: `[twins_collapsed]` of `known_unsupported.toml` lists the
//! ones that round-trip so ([`collapsed_gate`]).
//!
//! DuckDB's types follow trex's `map_hana_type`: a HANA `DATE` or `TIMESTAMP` column is text
//! on DuckDB, a `DECIMAL` is `DOUBLE`. A statement that computes with dates (most of the
//! corpus) is therefore Unsupported, as it should be.
//!
//! ## Rows
//!
//! Both statements run on HANA, so their values are compared bit for bit ([`cell`]): integers
//! as integers (of any width), a `DECIMAL` as its exact digits, a `DOUBLE` or `REAL` by its bits
//! (`-0.0` as `0.0`), text and temporal values as HANA delivers them. The column types must
//! agree too ([`type_class`]): a `DECIMAL` against a `DOUBLE` fails. The round trip returns `c1`
//! … `cN`, compared by position. Rows are compared as a
//! sequence when the original's `ORDER BY` determines the order (`expected_rows` says
//! `"ordered": true, "ties": false`), else as a multiset.
//!
//! ## The gate
//!
//! `fixtures/duckdb_to_hana/known_unsupported.toml` lists, per stage (`hana_to_duckdb`,
//! `duckdb_to_hana`) and construct, the statements that do not round-trip. A ratchet: the test
//! fails when a listed statement round-trips (remove it), an unlisted one does not, or one fails
//! (a HANA error, different rows or types, or a harness failure such as a DuckDB translation
//! that does not re-parse). A failing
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
use serde::Serialize;
use sqlrender_core::{
    translate_duckdb_to_hana_with_params, DuckDbParamType, HanaCatalog, HanaColumn, HanaTable,
    ParamValue, PushdownSql, TranslateError,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

/// The DuckDB catalog alias of the HANA database in the round trip.
const ALIAS: &str = "h";
/// The HANA schemas of the seeded CDM (the corpus placeholders' schemas).
const SCHEMAS: [&str; 3] = ["CDM", "VOCAB", "RESULTS"];
/// The stages of the round trip, as `known_unsupported.toml` names them.
const HANA_TO_DUCKDB: &str = "hana_to_duckdb";
const DUCKDB_TO_HANA: &str = "duckdb_to_hana";
/// The `known_unsupported.toml` section of statements that round-trip with the case twins
/// collapsed, and its one key.
const TWINS_COLLAPSED: &str = "twins_collapsed";
const COLLAPSED_KEY: &str = "round-trip";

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

/// The DuckDB type of a parameter of corpus type `ty` that stays a parameter (see the module
/// documentation): `text` and `integer`.
fn param_type(ty: &str) -> Option<DuckDbParamType> {
    match ty {
        "text" => Some(DuckDbParamType::Varchar),
        "integer" => Some(DuckDbParamType::Integer),
        _ => None,
    }
}

/// A value as hdbconnect binds it to the round trip: `None` is `NULL`.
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

/// The value bound to a parameter of corpus type `ty` in the round trip, as trex binds it.
fn bound_value(ty: &str) -> Option<Bound> {
    let value = &meta()["params"][ty];
    match ty {
        "text" => value.as_str().map(|s| Bound::Text(s.to_string())),
        "integer" => value.as_i64().map(Bound::Integer),
        _ => None,
    }
}

/// The pushdown's input: the DuckDB statement and the types of its parameters.
#[derive(Debug, Clone)]
struct Input {
    sql: String,
    types: Vec<DuckDbParamType>,
}

impl Input {
    /// A statement without parameters.
    fn plain(sql: &str) -> Self {
        Input {
            sql: sql.to_string(),
            types: Vec::new(),
        }
    }
}

/// The DuckDB translation of a corpus statement as a trex session would write it: each
/// schema-qualified table in catalog [`ALIAS`], each `$n` of a `time` parameter the literal of
/// `params[n - 1]`; text and integer parameters stay, with their DuckDB types.
fn round_trip_input(duckdb_sql: &str, params: &[String]) -> Result<Input, String> {
    let dialect = Dialect::get(DialectType::DuckDB);
    let statements = dialect.parse(duckdb_sql).map_err(|e| e.to_string())?;
    let [statement] = <[Expression; 1]>::try_from(statements)
        .map_err(|s| format!("{} DuckDB statements", s.len()))?;
    let literals: Vec<Option<Expression>> = params
        .iter()
        .map(|p| match param_type(p) {
            Some(_) => None,
            None => param_value(p).map(|(e, _)| e),
        })
        .collect();
    let types: Vec<DuckDbParamType> = params
        .iter()
        .map(|p| param_type(p).unwrap_or(DuckDbParamType::Other))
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
    let sql = dialect.generate(&out).map_err(|e| e.to_string())?;
    Ok(Input { sql, types })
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

/// HANA's catalog of the seeded CDM: per schema, its tables and views in name order, each with
/// its columns in declared order.
struct Base {
    schemas: BTreeMap<String, Vec<HanaTable>>,
}

impl Base {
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
        let rows = rs.into_iter().map(|row| {
            let (schema, table, name, data_type, _position): (String, String, String, String, i32) =
                row.and_then(|r| r.try_into())
                    .unwrap_or_else(|e| panic!("catalog row: {e}"));
            (schema, table, name, data_type)
        });
        Self::from_rows(rows)
    }

    /// From `(schema, table, column, DATA_TYPE_NAME)` in schema, table and column order.
    fn from_rows(rows: impl IntoIterator<Item = (String, String, String, String)>) -> Self {
        let mut schemas: BTreeMap<String, Vec<HanaTable>> = BTreeMap::new();
        for (schema, table, name, data_type) in rows {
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
        Base { schemas }
    }
}

/// [`Base`] under the rewriter's [`HanaCatalog`] contract, which is what trex does: a table
/// name that matches more than one object ignoring case is `None` (the statement declines), and
/// a table keeps all its columns (a column name that matches more than one is the rewriter's to
/// decline). The seed has such case twins everywhere (`"PERSON"` and `"person"`, `"PERSON_ID"`
/// and `"person_id"`, see the module documentation).
///
/// To measure what that costs, `resolve` names twins to collapse (the seed's twins hold the same
/// rows and values), as `schema.table` or `schema.table.column` in lower case; `all_columns`
/// collapses every column twin. [`Catalog::strict`] collapses none. A collapsed name resolves
/// as trex resolves case twins, the way its DuckDB path binds them: to the first match ignoring
/// case in the catalog's listing order (tables by name, columns by position), which in the
/// seed is the upper-case twin (`"PERSON"` sorts before `"person"`, and each view lists
/// `"PERSON_ID"` before `"person_id"`). The lookups are recorded.
struct Catalog<'a> {
    base: &'a Base,
    resolve: BTreeSet<String>,
    all_columns: bool,
    /// Table names that matched more than one object, as `schema.table` in lower case.
    ambiguous: RefCell<BTreeSet<String>>,
    /// Tables returned, as `schema.table` in lower case, with the keys of their column twins.
    returned: RefCell<BTreeMap<String, Vec<String>>>,
}

impl<'a> Catalog<'a> {
    fn new(base: &'a Base, resolve: BTreeSet<String>, all_columns: bool) -> Self {
        Catalog {
            base,
            resolve,
            all_columns,
            ambiguous: RefCell::default(),
            returned: RefCell::default(),
        }
    }

    fn strict(base: &'a Base) -> Self {
        Self::new(base, BTreeSet::new(), false)
    }
}

impl HanaCatalog for Catalog<'_> {
    fn schema(&self, name: &str) -> Option<String> {
        let mut found = self
            .base
            .schemas
            .keys()
            .filter(|s| s.eq_ignore_ascii_case(name));
        match (found.next(), found.next()) {
            (Some(s), None) => Some(s.clone()),
            _ => None,
        }
    }

    fn table(&self, schema: &str, name: &str) -> Option<HanaTable> {
        let table_key = format!(
            "{}.{}",
            schema.to_ascii_lowercase(),
            name.to_ascii_lowercase()
        );
        let found: Vec<&HanaTable> = self
            .base
            .schemas
            .get(schema)?
            .iter()
            .filter(|t| t.name.eq_ignore_ascii_case(name))
            .collect();
        let table = match found.as_slice() {
            [] => return None,
            [t] => *t,
            _ if !self.resolve.contains(&table_key) => {
                self.ambiguous.borrow_mut().insert(table_key);
                return None;
            }
            // The first in listing order, as trex resolves it.
            many => many[0],
        };
        let mut count = BTreeMap::<String, usize>::new();
        for c in &table.columns {
            *count.entry(c.name.to_ascii_lowercase()).or_default() += 1;
        }
        let twins = count
            .iter()
            .filter(|(_, n)| **n > 1)
            .map(|(c, _)| format!("{table_key}.{c}"))
            .collect();
        let mut seen = BTreeSet::new();
        let columns = table
            .columns
            .iter()
            .filter(|c| {
                let k = c.name.to_ascii_lowercase();
                let collapse =
                    self.all_columns || self.resolve.contains(&format!("{table_key}.{k}"));
                !collapse || seen.insert(k)
            })
            .cloned()
            .collect();
        self.returned.borrow_mut().insert(table_key, twins);
        Some(HanaTable {
            name: table.name.clone(),
            columns,
        })
    }
}

// ---------------------------------------------------------------------------------------------
// HANA

fn hana_connection() -> hdbconnect::Connection {
    let url = std::env::var("HANA_TEST_URL").expect("HANA_TEST_URL must be set");
    // ring and aws-lc-rs are both enabled in this test binary, so rustls cannot pick one itself
    // (as in the probe runner, tests/common/probe).
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let conn = hdbconnect::Connection::new(url.as_str())
        .unwrap_or_else(|e| panic!("connect to HANA_TEST_URL: {e}"));
    // D2E's ground-truth run executed the corpus in schema CDM.
    conn.statement("SET SCHEMA CDM")
        .unwrap_or_else(|e| panic!("SET SCHEMA CDM: {e}"));
    conn
}

/// A result: its column names and type classes ([`type_class`]), and its rows as [`cell`]s.
struct Rows {
    names: Vec<String>,
    types: Vec<String>,
    rows: Vec<Vec<String>>,
}

fn rows_of(rs: hdbconnect::ResultSet) -> Result<Rows, String> {
    let metadata = rs.metadata();
    let names = metadata
        .iter()
        .map(|f| f.displayname().to_string())
        .collect();
    let types = metadata.iter().map(|f| type_class(f.type_id())).collect();
    let mut rows = Vec::new();
    for row in rs {
        let row = row.map_err(|e| e.to_string())?;
        rows.push(row.map(cell).collect());
    }
    Ok(Rows { names, types, rows })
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

/// HANA `sql` prepared and run with `values` bound, one per `?`.
fn run_bound(
    hana: &hdbconnect::Connection,
    sql: &str,
    values: &[Option<Bound>],
) -> Result<Rows, String> {
    let mut stmt = hana.prepare(sql).map_err(|e| e.to_string())?;
    let response = stmt.execute(&values).map_err(|e| e.to_string())?;
    rows_of(response.into_result_set().map_err(|e| e.to_string())?)
}

/// The class of a HANA result column type compared between the original and the round trip:
/// integers of every width are one class (compared as integers), every other numeric type its
/// own (a `DECIMAL` against a `DOUBLE` is a type mismatch).
fn type_class(t: TypeId) -> String {
    match t {
        TypeId::TINYINT | TypeId::SMALLINT | TypeId::INT | TypeId::BIGINT => "integer".into(),
        TypeId::DOUBLE => "double".into(),
        TypeId::REAL => "real".into(),
        TypeId::CHAR
        | TypeId::VARCHAR
        | TypeId::NCHAR
        | TypeId::NVARCHAR
        | TypeId::STRING
        | TypeId::NSTRING
        | TypeId::SHORTTEXT
        | TypeId::TEXT
        | TypeId::CLOB
        | TypeId::NCLOB => "text".into(),
        TypeId::BOOLEAN => "boolean".into(),
        TypeId::DAYDATE => "date".into(),
        TypeId::LONGDATE | TypeId::SECONDDATE => "timestamp".into(),
        TypeId::SECONDTIME => "time".into(),
        other => format!("{other:?}"),
    }
}

/// A decimal number's digits in one form (as `common::probe::cells::exact`): no sign for zero,
/// no leading zeros before the point, no trailing zeros after it, no point without a fraction.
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

/// A HANA value, compared bit for bit: integers as integers, a `DECIMAL` as its exact digits,
/// a `DOUBLE` or `REAL` by its bits (`-0.0` as `0.0`), everything else as HANA delivers it.
fn cell(v: HdbValue<'static>) -> String {
    use HdbValue as H;
    match v {
        H::NULL => "null".to_string(),
        H::TINYINT(n) => format!("int:{n}"),
        H::SMALLINT(n) => format!("int:{n}"),
        H::INT(n) => format!("int:{n}"),
        H::BIGINT(n) => format!("int:{n}"),
        H::DECIMAL(d) => format!("decimal:{}", exact(&d.to_plain_string())),
        H::DOUBLE(x) => {
            let x = if x == 0.0 { 0.0 } else { x };
            format!("double:{:016x} ({x:e})", x.to_bits())
        }
        H::REAL(x) => {
            let x = if x == 0.0 { 0.0 } else { x };
            format!("real:{:08x} ({x:e})", x.to_bits())
        }
        H::BOOLEAN(b) => format!("bool:{b}"),
        H::STRING(s) => format!("text:{s}"),
        H::SYNC_NCLOB(l) => l
            .into_string()
            .map_or_else(|e| format!("nclob error: {e}"), |s| format!("text:{s}")),
        H::SYNC_CLOB(l) => l
            .into_string()
            .map_or_else(|e| format!("clob error: {e}"), |s| format!("text:{s}")),
        v @ (H::DAYDATE(_) | H::SECONDTIME(_) | H::LONGDATE(_) | H::SECONDDATE(_)) => {
            format!("temporal:{v}")
        }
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

/// The DuckDB statement of `row` as the pushdown gets it, or where the round trip stops
/// before: at HANA → DuckDB, or a harness failure (the DuckDB statement does not re-parse).
fn pushdown_input(row: &Row) -> Result<Input, Outcome> {
    let duckdb = translate_row(row, "duckdb")
        .map_err(|construct| Outcome::Unsupported(HANA_TO_DUCKDB, construct))?;
    round_trip_input(&duckdb, &row.params).map_err(|e| {
        Outcome::Failed(format!(
            "harness: the DuckDB translation does not re-parse or re-generate: {}",
            error_class(&e)
        ))
    })
}

/// The pushdown of `input` with `catalog`, or the construct that stops it.
fn pushdown(input: &Input, catalog: &Catalog) -> Result<PushdownSql, String> {
    translate_duckdb_to_hana_with_params(&input.sql, ALIAS, None, catalog, &input.types)
        .map_err(construct)
}

/// The values the round trip of `row` binds, one per `?` of `push` (see the module
/// documentation), or why they are not bound.
fn round_trip_values(row: &Row, push: &PushdownSql) -> Result<Vec<Option<Bound>>, String> {
    let text: Vec<Option<String>> = row
        .params
        .iter()
        .map(|p| param_value(p).map(|(_, text)| text))
        .collect();
    let values: Vec<ParamValue> = row
        .params
        .iter()
        .zip(&text)
        .map(|(p, t)| match (p.as_str(), t) {
            ("text", Some(t)) => ParamValue::Text(t),
            ("integer", Some(t)) => t.parse().map_or(ParamValue::Null, ParamValue::Integer),
            _ => ParamValue::Null,
        })
        .collect();
    if !push.admits(&values) {
        return Err("the parameter values are not admitted".to_string());
    }
    push.binds
        .iter()
        .map(|&i| {
            bound_value(&row.params[i])
                .map(Some)
                .ok_or_else(|| format!("no value for a {} parameter", row.params[i]))
        })
        .collect()
}

fn show(rows: &[Vec<String>]) -> String {
    rows.iter()
        .take(3)
        .map(|r| format!("({})", r.join(", ")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The rows of `row`'s original and of its pushdown on HANA, compared.
fn compare_on_hana(row: &Row, push: &PushdownSql, hana: &hdbconnect::Connection) -> Outcome {
    let original = match run_original(hana, row) {
        Ok(rows) => rows,
        Err(e) => return Outcome::Failed(format!("the original fails on HANA: {e}")),
    };
    let values = match round_trip_values(row, push) {
        Ok(values) => values,
        Err(e) => return Outcome::Failed(format!("the round trip's parameters: {e}")),
    };
    let trip = if values.is_empty() {
        hana.query(push.sql.as_str())
            .map_err(|e| e.to_string())
            .and_then(rows_of)
    } else {
        run_bound(hana, &push.sql, &values)
    };
    let trip = match trip {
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
    if original.types != trip.types {
        return Outcome::Failed(format!(
            "column types differ: original {:?}, round trip {:?}",
            original.types, trip.types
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

/// `row` round-tripped with the strict catalog and, where it translates, compared on HANA;
/// also its pushdown input, for [`ambiguity`].
fn check(row: &Row, hana: &hdbconnect::Connection, base: &Base) -> (Outcome, Option<Input>) {
    let input = match pushdown_input(row) {
        Ok(input) => input,
        Err(outcome) => return (outcome, None),
    };
    let outcome = match pushdown(&input, &Catalog::strict(base)) {
        Ok(push) => compare_on_hana(row, &push, hana),
        Err(c) => Outcome::Unsupported(DUCKDB_TO_HANA, c),
    };
    (outcome, Some(input))
}

// ---------------------------------------------------------------------------------------------
// Case-ambiguous names

/// The construct of a column name that matches more than one column ignoring case.
const COLUMN_AMBIGUOUS: &str = "DuckDB column name ambiguous by case on HANA";

/// What case-ambiguous names cost a statement the strict catalog declines at one.
struct Ambiguity {
    /// The outcome with every case twin collapsed.
    resolved: Result<PushdownSql, String>,
    /// The ambiguous table names the statement uses (`schema.table`), and, where `resolved`
    /// translates, the fewest column names (`schema.table.column`) to collapse with them for it
    /// to translate.
    names: Vec<String>,
}

fn outcome_key(r: &Result<PushdownSql, String>) -> &str {
    match r {
        Ok(_) => "translates",
        Err(c) => c,
    }
}

/// [`Ambiguity`] of a statement whose pushdown `input` the strict catalog declines at a
/// case-ambiguous name, else None.
fn ambiguity(input: &Input, base: &Base) -> Option<Ambiguity> {
    let strict = Catalog::strict(base);
    let first = pushdown(input, &strict);
    let at_table = !strict.ambiguous.borrow().is_empty();
    if first.is_ok() || !(at_table || outcome_key(&first) == COLUMN_AMBIGUOUS) {
        return None;
    }
    // Collapse every table the statement finds ambiguous, and every column twin.
    let mut tables = BTreeSet::new();
    let (resolved, returned) = loop {
        let catalog = Catalog::new(base, tables.clone(), true);
        let out = pushdown(input, &catalog);
        let ambiguous = catalog.ambiguous.take();
        if ambiguous.is_empty() {
            break (out, catalog.returned.take());
        }
        tables.extend(ambiguous);
    };
    let mut names: Vec<String> = tables.iter().cloned().collect();
    if resolved.is_ok() {
        // The fewest column twins: drop each one whose collapse the translation does not need.
        let mut needed: BTreeSet<String> = returned.into_values().flatten().collect();
        for c in needed.clone() {
            let mut trial: BTreeSet<String> = tables.clone();
            trial.extend(needed.iter().filter(|n| **n != c).cloned());
            if pushdown(input, &Catalog::new(base, trial, false)).is_ok() {
                needed.remove(&c);
            }
        }
        names.extend(needed);
    }
    Some(Ambiguity { resolved, names })
}

/// The report section on case-ambiguous names, and the outcome of each statement that declines
/// at one with every twin collapsed: those that then translate are compared on HANA, gated by
/// `[twins_collapsed]` of `known_unsupported.toml` (see [`collapsed_gate`]).
fn ambiguity_report<'r>(
    rows: &'r [Row],
    inputs: &BTreeMap<&str, Input>,
    base: &Base,
    hana: &hdbconnect::Connection,
) -> (String, BTreeMap<&'r str, Outcome>) {
    let mut outcomes = BTreeMap::new();
    let mut found: Vec<(&Row, Ambiguity)> = Vec::new();
    for row in rows {
        if let Some(input) = inputs.get(row.id.as_str()) {
            if let Some(a) = ambiguity(input, base) {
                found.push((row, a));
            }
        }
    }
    let only: Vec<&(&Row, Ambiguity)> = found.iter().filter(|(_, a)| a.resolved.is_ok()).collect();
    let mut out = format!(
        "\n### Case-ambiguous names\n\n\
         {} statements decline at a name that is ambiguous by case on HANA (the seed's \
         `\"PERSON\"`/`\"person\"` twins). With every twin collapsed to its upper-case member, \
         **{} translate** (they decline only because of case-ambiguous names); {} stop at \
         another construct.\n",
        found.len(),
        only.len(),
        found.len() - only.len()
    );
    let mut by_name = BTreeMap::<&str, Vec<&str>>::new();
    for (row, a) in &only {
        for n in &a.names {
            by_name.entry(n.as_str()).or_default().push(row.id.as_str());
        }
    }
    if !only.is_empty() {
        let _ = writeln!(
            out,
            "\nNames those {} statements need resolved:\n\n| statements | name |\n|---:|---|",
            only.len()
        );
        let mut names: Vec<_> = by_name.iter().collect();
        names.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(b.0)));
        for (name, ids) in names {
            let _ = writeln!(out, "| {} | `{name}` |", ids.len());
        }
        let _ = writeln!(out, "\nWith the twins collapsed, on HANA:\n");
        for (row, a) in &only {
            let push = a.resolved.as_ref().expect("filtered on is_ok");
            let outcome = compare_on_hana(row, push, hana);
            let verdict = match &outcome {
                Outcome::Agrees(n) => format!("agrees ({n} rows)"),
                Outcome::Failed(why) => format!("FAILED: {why}"),
                Outcome::Unsupported(..) => unreachable!("compare_on_hana does not decline"),
            };
            let _ = writeln!(out, "- {}: {verdict}; names {}", row.id, a.names.join(", "));
            outcomes.insert(row.id.as_str(), outcome);
        }
    }
    let mut tables = BTreeMap::<&str, usize>::new();
    for (_, a) in &found {
        for n in a.names.iter().filter(|n| n.matches('.').count() == 1) {
            *tables.entry(n.as_str()).or_default() += 1;
        }
    }
    if !tables.is_empty() {
        let _ = writeln!(
            out,
            "\nCase-ambiguous table names the {} statements use:\n\n| statements | table |\n|---:|---|",
            found.len()
        );
        let mut rows: Vec<_> = tables.into_iter().collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        for (name, n) in rows {
            let _ = writeln!(out, "| {n} | `{name}` |");
        }
    }
    let mut after = BTreeMap::<&str, usize>::new();
    for (row, a) in found.iter().filter(|(_, a)| a.resolved.is_err()) {
        *after.entry(outcome_key(&a.resolved)).or_default() += 1;
        outcomes.insert(
            row.id.as_str(),
            Outcome::Unsupported(DUCKDB_TO_HANA, outcome_key(&a.resolved).to_string()),
        );
    }
    if !after.is_empty() {
        let _ = writeln!(
            out,
            "\nThe others, with the twins collapsed, stop at:\n\n| statements | construct |\n|---:|---|"
        );
        let mut rows: Vec<_> = after.into_iter().collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        for (construct, n) in rows {
            let _ = writeln!(out, "| {n} | {} |", construct.replace('|', "\\|"));
        }
    }
    (out, outcomes)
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
        if stage == TWINS_COLLAPSED {
            continue;
        }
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

/// `[twins_collapsed]` of `known_unsupported.toml`: the statements the strict catalog declines
/// at a case-ambiguous name that, with every twin collapsed as trex resolves them, translate and
/// return HANA's rows.
fn known_collapsed() -> BTreeSet<String> {
    let path = known_unsupported_path();
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let table: toml::Table = toml::from_str(&text).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let Some(section) = table.get(TWINS_COLLAPSED) else {
        return BTreeSet::new();
    };
    let section = section
        .as_table()
        .unwrap_or_else(|| panic!("{path:?}: [{TWINS_COLLAPSED}] is not a table"));
    let mut out = BTreeSet::new();
    for (key, list) in section {
        assert_eq!(
            key, COLLAPSED_KEY,
            "{path:?}: [{TWINS_COLLAPSED}] has only {COLLAPSED_KEY:?}"
        );
        for id in list
            .as_array()
            .unwrap_or_else(|| panic!("{path:?}: [{TWINS_COLLAPSED}] {key:?} is not a list"))
        {
            let id = id
                .as_str()
                .unwrap_or_else(|| panic!("{path:?}: [{TWINS_COLLAPSED}] {key:?}: not a string"));
            assert!(
                out.insert(id.to_string()),
                "{path:?}: [{TWINS_COLLAPSED}] lists {id} twice"
            );
        }
    }
    out
}

/// The twins-collapsed outcomes ([`ambiguity_report`]) against `[twins_collapsed]`: a listed
/// statement must still decline strictly at a case-ambiguous name, translate with the twins
/// collapsed and agree on HANA; an unlisted one that does is to be added; any that translates
/// and does not agree fails. The problems, and the section that would hold.
fn collapsed_gate(outcomes: &BTreeMap<&str, Outcome>) -> (Vec<String>, String) {
    let known = known_collapsed();
    let mut problems = Vec::new();
    for id in &known {
        match outcomes.get(id.as_str()) {
            Some(Outcome::Agrees(_)) => {}
            Some(Outcome::Unsupported(_, c)) => problems.push(format!(
                "[{TWINS_COLLAPSED}] {id} no longer translates with the twins collapsed: {c}"
            )),
            Some(Outcome::Failed(_)) => {} // reported below
            None => problems.push(format!(
                "[{TWINS_COLLAPSED}] {id} no longer declines at a case-ambiguous name only: \
                 remove it (and see its strict outcome)"
            )),
        }
    }
    let mut agrees = Vec::new();
    for (id, outcome) in outcomes {
        match outcome {
            Outcome::Agrees(_) => {
                agrees.push(*id);
                if !known.contains(*id) {
                    problems.push(format!(
                        "{id} round-trips with the twins collapsed: add it to [{TWINS_COLLAPSED}]"
                    ));
                }
            }
            Outcome::Failed(why) => {
                problems.push(format!("{id} FAILED with the twins collapsed: {why}"));
            }
            Outcome::Unsupported(..) => {}
        }
    }
    let mut section = format!(
        "\n# The statements above that decline only at a case-ambiguous name (the seed's\n\
         # \"PERSON\"/\"person\" twins): with every twin resolved as trex resolves it (the first\n\
         # match ignoring case in listing order, the upper-case twin), they translate and return\n\
         # HANA's rows. Gated like the rest: one that stops translating or agreeing fails.\n\
         [{TWINS_COLLAPSED}]\n"
    );
    let _ = writeln!(
        section,
        "{} = {}",
        toml_str(COLLAPSED_KEY),
        toml_ids(&agrees)
    );
    (problems, section)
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

/// The input to the pushdown: tables in the catalog alias, `time` parameters as literals, text
/// and integer parameters typed, on the AST.
#[test]
fn round_trip_input_qualifies_tables_and_types_parameters() {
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
        "c.concept_name = $1",
        "CAST(CAST('2000-01-01 00:00:00' AS TIMESTAMP) AS DATE)",
        "FROM w LIMIT $2",
    ] {
        assert!(got.sql.contains(part), "{part:?} not in {}", got.sql);
    }
    assert!(!got.sql.contains("$3"), "{}", got.sql);
    assert_eq!(
        got.types,
        [
            DuckDbParamType::Varchar,
            DuckDbParamType::Integer,
            DuckDbParamType::Other
        ]
    );
    // A one-part name (a WITH name, a temporary table) and a parameter without a type stay.
    let got = round_trip_input(
        "SELECT * FROM \"#MRI_PLUGIN_abc123\" WHERE x = $2",
        &["text".into()],
    )
    .unwrap();
    assert!(
        got.sql.contains("FROM \"#MRI_PLUGIN_abc123\" WHERE"),
        "{}",
        got.sql
    );
    assert!(got.sql.contains("$2"), "{}", got.sql);
}

/// The corpus shape with its text parameter: translated, the parameter bound once, ASCII.
#[test]
fn corpus_upper_parameter() {
    let input = round_trip_input(
        "SELECT d.person_id FROM cdm.death AS d \
         WHERE (UPPER(CAST(d.person_id AS VARCHAR)) = UPPER($1))",
        &["text".into()],
    )
    .unwrap();
    let base = small_base();
    let push = pushdown(&input, &Catalog::strict(&base)).unwrap_or_else(|c| panic!("{c}"));
    assert!(
        push.sql.contains("= UPPER(CAST(? AS NVARCHAR(5000)))"),
        "{}",
        push.sql
    );
    assert_eq!(push.binds, [0]);
    assert!(push.params[0].ascii);
    assert!(push.admits(&[ParamValue::Text("1")]));
}

/// A small seeded-CDM catalog for the tests without HANA: `CDM.PERSON` and its case twin view
/// `CDM.person`, each with `PERSON_ID` and its twin `person_id`, and `CDM.DEATH`.
fn small_base() -> Base {
    let col = |t: &str, c: &str, ty: &str| {
        (
            "CDM".to_string(),
            t.to_string(),
            c.to_string(),
            ty.to_string(),
        )
    };
    Base::from_rows([
        col("DEATH", "PERSON_ID", "INTEGER"),
        col("PERSON", "PERSON_ID", "INTEGER"),
        col("PERSON", "person_id", "INTEGER"),
        col("PERSON", "YEAR_OF_BIRTH", "INTEGER"),
        col("person", "PERSON_ID", "INTEGER"),
        col("person", "person_id", "INTEGER"),
        col("person", "YEAR_OF_BIRTH", "INTEGER"),
    ])
}

/// A `WITH` name that shadows a schema-qualified table: only `cdm.person` goes to the HANA
/// catalog, `FROM person` reads the `WITH` query.
#[test]
fn cte_shadowing_a_schema_qualified_table() {
    let input = round_trip_input(
        "WITH person AS (SELECT d.person_id FROM cdm.death AS d WHERE d.person_id > 1) \
         SELECT person.person_id FROM person",
        &[],
    )
    .unwrap();
    let sql = &input.sql;
    assert!(sql.contains("FROM h.cdm.death AS d"), "{sql}");
    assert!(sql.contains("FROM person"), "{sql}");
    assert!(
        !sql.contains("h.person") && !sql.contains("cdm.person"),
        "{sql}"
    );
    let base = small_base();
    let push = pushdown(&input, &Catalog::strict(&base)).unwrap_or_else(|c| panic!("{c}: {sql}"));
    assert!(push.sql.contains("\"CDM\".\"DEATH\""), "{}", push.sql);
    assert!(!push.sql.contains("\"PERSON\""), "{}", push.sql);
    assert_eq!(push.columns, 1);
}

/// The strict catalog follows the rewriter's contract: a table name ambiguous by case is None;
/// with the twins resolved, a column ambiguous by case is the rewriter's to decline; with every
/// twin collapsed, the statement translates, and [`ambiguity`] names exactly the twins it needs.
#[test]
fn case_twins_decline_unless_resolved() {
    let base = small_base();
    let strict = Catalog::strict(&base);
    assert!(strict.table("CDM", "person").is_none());
    assert!(strict.ambiguous.borrow().contains("cdm.person"));
    assert_eq!(
        strict.table("CDM", "death").map(|t| t.name),
        Some("DEATH".to_string())
    );
    let input = &Input::plain("SELECT p.person_id FROM h.cdm.person AS p");
    assert_eq!(
        pushdown(input, &strict).err().as_deref(),
        Some("DuckDB table unknown to HANA")
    );
    let tables = Catalog::new(&base, BTreeSet::from(["cdm.person".to_string()]), false);
    assert_eq!(
        pushdown(input, &tables).err().as_deref(),
        Some(COLUMN_AMBIGUOUS)
    );
    let a = ambiguity(input, &base).expect("declines at a case-ambiguous name");
    assert!(a.resolved.is_ok());
    assert_eq!(a.names, ["cdm.person", "cdm.person.person_id"]);
    // Collapsed as trex resolves twins: the first in listing order, the upper-case twin.
    let collapsed = Catalog::new(&base, BTreeSet::from(["cdm.person".to_string()]), true);
    let t = collapsed.table("CDM", "person").expect("collapsed");
    assert_eq!(t.name, "PERSON");
    let names: Vec<&str> = t.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["PERSON_ID", "YEAR_OF_BIRTH"]);
    // A statement without ambiguous names has no Ambiguity.
    assert!(ambiguity(
        &Input::plain("SELECT d.person_id FROM h.cdm.death AS d"),
        &base
    )
    .is_none());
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
    // A statement that round-trips with the twins collapsed declines strictly.
    let strict = &known_unsupported()[DUCKDB_TO_HANA];
    for id in known_collapsed() {
        assert!(
            strict.contains_key(&id),
            "[{TWINS_COLLAPSED}] {id} is not listed under [{DUCKDB_TO_HANA}]"
        );
    }
}

/// The snapshot of the corpus round trip: for each `SELECT`, its DuckDB statement and its HANA
/// statement (or the stage and construct that stop it) and the `?` binds. Parameter values
/// never appear. Needs no HANA connection beyond `base`.
fn corpus_snapshot(rows: &[Row], base: &Base) -> String {
    // A pushdown as the snapshot's two lines: the HANA text (or the construct) and the binds.
    fn lines(r: &Result<PushdownSql, String>) -> (String, String) {
        match r {
            Ok(push) => (push.sql.clone(), format!("{:?}", push.binds)),
            Err(c) => (format!("[{DUCKDB_TO_HANA}] {c}"), "-".to_string()),
        }
    }
    let mut out = String::new();
    for row in rows {
        let _ = writeln!(out, "== {}", row.id);
        match pushdown_input(row) {
            Err(Outcome::Unsupported(stage, c)) => {
                let _ = writeln!(
                    out,
                    "[{stage}] {c}\n-\nbinds=-\ncollapsed: -\ncollapsed binds=-"
                );
            }
            Err(Outcome::Failed(why)) => {
                let _ = writeln!(
                    out,
                    "[harness] {why}\n-\nbinds=-\ncollapsed: -\ncollapsed binds=-"
                );
            }
            Err(Outcome::Agrees(_)) => unreachable!("pushdown_input never agrees"),
            Ok(input) => {
                let strict = pushdown(&input, &Catalog::strict(base));
                // With every case twin collapsed, as the collapsed gate resolves them; a
                // statement the strict catalog does not decline at a name is the same.
                let collapsed = match ambiguity(&input, base) {
                    Some(a) => a.resolved,
                    None => strict.clone(),
                };
                let ((sql, binds), (csql, cbinds)) = (lines(&strict), lines(&collapsed));
                let _ = writeln!(
                    out,
                    "{}\n{sql}\nbinds={binds}\ncollapsed: {csql}\ncollapsed binds={cbinds}",
                    input.sql
                );
            }
        }
    }
    out
}

/// Compares `snapshot` with `fixtures/duckdb_to_hana/corpus_snapshot.txt` before any statement
/// runs on HANA. `SNAPSHOT_BLESS` writes the file; a mismatch (or a missing file) writes the
/// would-be file to `$DUCKDB_TO_HANA_GATE_OUT` and fails.
fn check_corpus_snapshot(snapshot: &str) {
    let path = common::fixtures_dir().join("duckdb_to_hana/corpus_snapshot.txt");
    if std::env::var_os("SNAPSHOT_BLESS").is_some_and(|v| !v.is_empty()) {
        std::fs::write(&path, snapshot).unwrap_or_else(|e| panic!("write {path:?}: {e}"));
        println!("blessed {path:?}");
        return;
    }
    let committed = std::fs::read_to_string(&path).ok();
    if committed.as_deref() == Some(snapshot) {
        return;
    }
    if let Some(dir) = std::env::var_os("DUCKDB_TO_HANA_GATE_OUT") {
        std::fs::create_dir_all(&dir).unwrap();
        let out = std::path::Path::new(&dir).join("corpus_snapshot.txt");
        std::fs::write(&out, snapshot).unwrap_or_else(|e| panic!("write {out:?}: {e}"));
    }
    match committed {
        None => panic!(
            "{path:?} is missing: bless it with SNAPSHOT_BLESS=1 (db-exec workflow_dispatch input \
             `bless`)"
        ),
        Some(old) => {
            let a: Vec<&str> = old.lines().collect();
            let b: Vec<&str> = snapshot.lines().collect();
            let at = a
                .iter()
                .zip(&b)
                .position(|(x, y)| x != y)
                .unwrap_or(a.len().min(b.len()));
            panic!(
                "the corpus round trip differs from {path:?} ({} lines committed, {} now; first \
                 difference at line {}):\n  committed: {}\n  now:       {}\nthe would-be file is in \
                 $DUCKDB_TO_HANA_GATE_OUT/corpus_snapshot.txt; bless with SNAPSHOT_BLESS=1 if intended",
                a.len(),
                b.len(),
                at + 1,
                a.get(at).unwrap_or(&"<end>"),
                b.get(at).unwrap_or(&"<end>")
            );
        }
    }
}

#[test]
#[ignore = "needs HANA_TEST_URL and the Eunomia CDM (tools/hana/hana_seed.py); run with --include-ignored"]
fn corpus_round_trips_on_hana_express() {
    let hana = hana_connection();
    let base = Base::from_hana(&hana);
    for schema in SCHEMAS {
        assert!(
            base.schemas.get(schema).is_some_and(|t| !t.is_empty()),
            "no tables in HANA schema {schema}: seed the CDM with tools/hana/hana_seed.py"
        );
    }
    let rows = selects();
    check_corpus_snapshot(&corpus_snapshot(&rows, &base));
    let mut inputs = BTreeMap::<&str, Input>::new();
    let outcomes: Vec<(&Row, Outcome)> = rows
        .iter()
        .map(|r| {
            let (outcome, input) = check(r, &hana, &base);
            if let Some(input) = input {
                inputs.insert(r.id.as_str(), input);
            }
            (r, outcome)
        })
        .collect();
    for (row, outcome) in &outcomes {
        match outcome {
            Outcome::Agrees(n) => println!("  agrees      {}  {n} rows", row.id),
            Outcome::Unsupported(stage, c) => println!("  unsupported {}  [{stage}] {c}", row.id),
            Outcome::Failed(why) => println!("  FAILED      {}  {why}", row.id),
        }
    }
    let (mut problems, mut proposal, mut report) = gate(&outcomes);
    let (ambiguity, collapsed) = ambiguity_report(&rows, &inputs, &base, &hana);
    report.push_str(&ambiguity);
    let (collapsed_problems, collapsed_section) = collapsed_gate(&collapsed);
    problems.extend(collapsed_problems);
    proposal.push_str(&collapsed_section);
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
