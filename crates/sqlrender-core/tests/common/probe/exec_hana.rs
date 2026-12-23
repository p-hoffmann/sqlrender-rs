//! The HANA executor: the database of `HANA_TEST_URL` (an `hdbsql://` or `hdbsqls://` URL, never
//! printed: it holds the password), the seed in schema `PROBE`.
//!
//! A result's column types are hdbconnect's [`TypeId`] names (`INT`, `DECIMAL`, `DAYDATE`, …).
//! Under trex's topology, [`trex_type`] gives the DuckDB type trex's scan makes of each, and
//! [`cast_removes`] says whether trex's outer `CAST` to DuckDB's type removes the difference.

use super::cells::{float, hana_timestamp, withheld, Cell};
use super::format::Topology;
use super::{Bound, Column, Executor, Rows, Table};
use hdbconnect::{HdbValue, TypeId};
use serde::Serialize;
use sqlrender_core::engine::Engine;
use std::sync::{Mutex, MutexGuard};

/// The schema the seed is in.
pub const SCHEMA: &str = "PROBE";

/// Held by the one live HANA executor of the test process: the probes' schema is shared.
static HANA: Mutex<()> = Mutex::new(());

/// A connection to the HANA database of `HANA_TEST_URL` (never printed: it holds the password).
pub fn hana_connect() -> hdbconnect::Connection {
    let url = std::env::var("HANA_TEST_URL").expect("HANA_TEST_URL must be set");
    // ring and aws-lc-rs are both enabled in this test binary, so rustls cannot pick one itself.
    // Deprecated for lacking post-quantum key exchange, which a CI test against HANA Express does
    // not need; ring is the provider hdbconnect is built for.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    hdbconnect::Connection::new(url.as_str())
        .unwrap_or_else(|e| panic!("connect to HANA_TEST_URL: {}", hana_error(&e)))
}

/// A HANA error as `[code] text` when the server sent one.
pub fn hana_error(e: &hdbconnect::HdbError) -> String {
    match e.server_error() {
        Some(se) => format!("[{}] {}", se.code(), se.text()),
        None => e.to_string(),
    }
}

/// DuckDB's type of a HANA result column in trex: `map_hana_type`. `hana` is a [`TypeId`] name.
pub fn trex_type(hana: &str) -> &'static str {
    match hana {
        "BOOLEAN" => "BOOLEAN",
        "TINYINT" | "SMALLINT" => "SMALLINT",
        "INT" => "INTEGER",
        "BIGINT" => "BIGINT",
        "REAL" => "FLOAT",
        "DOUBLE" | "DECIMAL" | "FIXED8" | "FIXED12" | "FIXED16" => "DOUBLE",
        "BINARY" | "VARBINARY" | "BLOB" | "BLOCATOR" | "BINTEXT" => "BLOB",
        _ => "VARCHAR",
    }
}

/// Whether a HANA result column of type `hana` (a [`TypeId`] name), through `map_hana_type`,
/// has DuckDB's type `duck` up to a difference trex's outer `CAST` to `duck` removes without
/// changing a value:
///
/// - another integer type: a wider one (`TINYINT` → `SMALLINT` → `INTEGER` → `BIGINT` →
///   `HUGEINT`, `TINYINT` only of a parameter), or a narrower one, which HANA may return where
///   DuckDB keeps `SMALLINT` (`s + 1`, `INTEGER` on HANA): the values are compared as numbers,
///   and a value outside DuckDB's type fails trex's cast where DuckDB fails too (it overflows);
/// - `SMALLINT`, `INTEGER`, `BIGINT` or `FLOAT` → `DOUBLE`;
/// - the ISO text of a HANA `DATE` → `DATE`, of a `TIMESTAMP` or `SECONDDATE` → `TIMESTAMP`;
/// - a `DOUBLE` → `DECIMAL(p,s)`: this cast changes the value, and is DuckDB's own conversion
///   of the same `DOUBLE` (the translator's "Decimal output columns"), so the runner applies it
///   to the target's values first (`runner::outer_decimal_cast`).
///
/// Nothing else: no text to a number or date, no `DOUBLE` to an integer.
pub fn cast_removes(hana: &str, duck: &str) -> bool {
    const INTEGERS: [&str; 5] = ["TINYINT", "SMALLINT", "INTEGER", "BIGINT", "HUGEINT"];
    let mapped = trex_type(hana);
    let rank = |t: &str| INTEGERS.iter().position(|i| *i == t);
    mapped == duck
        || (rank(mapped).is_some() && rank(duck).is_some())
        || (duck == "DOUBLE" && (rank(mapped).is_some() || mapped == "FLOAT"))
        || (hana == "DAYDATE" && duck == "DATE")
        || (matches!(hana, "LONGDATE" | "SECONDDATE") && duck == "TIMESTAMP")
        || (hana == "DOUBLE" && duck.starts_with("DECIMAL("))
}

/// A HANA value in its natural [`Cell`] form: a decimal with HANA's digits, a float bit for bit,
/// a date or timestamp in [`Cell`]'s form ([`hana_timestamp`]), a time of day as text.
pub fn hana_cell(v: &HdbValue<'static>) -> Cell {
    use HdbValue as H;
    match v {
        H::NULL => Cell::Null,
        H::TINYINT(n) => Cell::Exact(n.to_string()),
        H::SMALLINT(n) => Cell::Exact(n.to_string()),
        H::INT(n) => Cell::Exact(n.to_string()),
        H::BIGINT(n) => Cell::Exact(n.to_string()),
        H::DECIMAL(d) => Cell::Exact(d.to_plain_string()),
        H::DOUBLE(x) => Cell::Approx(float(*x, false)),
        H::REAL(x) => Cell::Approx(float(f64::from(*x), false)),
        H::BOOLEAN(b) => Cell::Bool(*b),
        H::STRING(s) => Cell::Text(s.clone()),
        H::DAYDATE(_) => Cell::Date(v.to_string()),
        H::LONGDATE(_) | H::SECONDDATE(_) => Cell::Timestamp(hana_timestamp(&v.to_string())),
        H::SECONDTIME(_) => Cell::Text(v.to_string()),
        _ => Cell::Other(format!("hana {v:?}")),
    }
}

/// A value as hdbconnect binds it (`None` is `NULL`).
#[derive(Serialize)]
#[serde(untagged)]
enum HanaBind {
    Text(String),
    Integer(i64),
    Float(f64),
}

/// The value as hdbconnect binds it (an error names the type only).
fn hana_bind(b: &Bound) -> Result<Option<HanaBind>, String> {
    Ok(match b {
        Bound::Null(_) => None,
        Bound::Text(s) => Some(HanaBind::Text(s.clone())),
        Bound::Float(x) => Some(HanaBind::Float(*x)),
        Bound::Integer(t, n) => {
            Some(HanaBind::Integer(i64::try_from(*n).map_err(|_| {
                format!("a {} value outside BIGINT", t.name())
            })?))
        }
    })
}

/// How HANA spells a seeded name: an unquoted (lower-case) name in upper case.
fn spelled(name: &str) -> String {
    if name == name.to_lowercase() {
        name.to_uppercase()
    } else {
        name.to_string()
    }
}

/// The HANA executor (see the module documentation).
pub struct Hana {
    conn: hdbconnect::Connection,
    _held: MutexGuard<'static, ()>,
}

impl Hana {
    /// Connects to `HANA_TEST_URL` (panics if that fails), once no other HANA executor of this
    /// process lives.
    pub fn connect() -> Hana {
        let held = HANA.lock().unwrap_or_else(|p| p.into_inner());
        Hana {
            conn: hana_connect(),
            _held: held,
        }
    }

    /// The connection, for checks the executor does not cover.
    pub fn connection(&self) -> &hdbconnect::Connection {
        &self.conn
    }

    fn result(rs: hdbconnect::ResultSet) -> Result<Rows, String> {
        let metadata = rs.metadata();
        let columns: Vec<(String, String)> = metadata
            .iter()
            .map(|f| (f.displayname().to_string(), type_name(f.type_id())))
            .collect();
        let mut rows: Vec<Vec<Cell>> = Vec::new();
        for row in rs {
            let row = row.map_err(|e| hana_error(&e))?;
            rows.push(row.map(|v| hana_cell(&v)).collect());
        }
        Ok(Rows { columns, rows })
    }
}

/// hdbconnect's name of a [`TypeId`].
pub fn type_name(t: TypeId) -> String {
    format!("{t:?}")
}

impl Executor for Hana {
    fn engine(&self) -> Engine {
        Engine::Hana
    }

    fn seed(&mut self, statements: &[String]) -> Result<(), String> {
        // A schema left by an earlier run.
        let _ = self.conn.statement(format!("DROP SCHEMA {SCHEMA} CASCADE"));
        for s in [
            format!("CREATE SCHEMA {SCHEMA}"),
            format!("SET SCHEMA {SCHEMA}"),
        ]
        .iter()
        .chain(statements)
        {
            self.conn
                .statement(s.as_str())
                .map_err(|e| format!("HANA seed: {}\n{s}", hana_error(&e)))?;
        }
        Ok(())
    }

    fn names(&self, schema: &str, table: &str) -> Vec<String> {
        vec![spelled(schema), spelled(table)]
    }

    fn catalog(&self, schema: &str) -> Vec<Table> {
        let rs = self
            .conn
            .query(format!(
                "SELECT TABLE_NAME, COLUMN_NAME, DATA_TYPE_NAME FROM SYS.TABLE_COLUMNS \
                 WHERE SCHEMA_NAME = '{}' ORDER BY TABLE_NAME, POSITION",
                schema.replace('\'', "''")
            ))
            .unwrap_or_else(|e| panic!("SYS.TABLE_COLUMNS: {}", hana_error(&e)));
        let mut tables: Vec<Table> = Vec::new();
        for row in rs {
            let (table, name, target_type): (String, String, String) = row
                .and_then(|r| r.try_into())
                .unwrap_or_else(|e| panic!("SYS.TABLE_COLUMNS row: {}", hana_error(&e)));
            if tables.last().is_none_or(|t| t.name != table) {
                tables.push(Table {
                    name: table,
                    columns: Vec::new(),
                });
            }
            let t = tables.last_mut().expect("pushed above");
            t.columns.push(Column { name, target_type });
        }
        tables
    }

    fn query(&mut self, sql: &str, binds: &[Bound]) -> Result<Rows, String> {
        if binds.is_empty() {
            let rs = self.conn.query(sql).map_err(|e| hana_error(&e))?;
            return Self::result(rs);
        }
        let values: Vec<Option<HanaBind>> =
            binds.iter().map(hana_bind).collect::<Result<_, _>>()?;
        let mut stmt = self.conn.prepare(sql).map_err(|e| hana_error(&e))?;
        let mut run = || -> Result<Rows, String> {
            let response = stmt.execute(&values).map_err(|e| hana_error(&e))?;
            Self::result(response.into_result_set().map_err(|e| hana_error(&e))?)
        };
        run().map_err(|e| withheld(e, binds))
    }

    fn source_view(&mut self, topology: Topology, _target: &dyn Executor) -> Result<(), String> {
        match topology {
            Topology::Native => Ok(()),
            Topology::TrexHanaScan => Err("HANA is not a source under trex's topology".into()),
        }
    }
}
