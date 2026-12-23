//! The DuckDB executor: an in-memory database, the seed in schema `memory.probe`.
//!
//! ## trex's topology
//!
//! trex's DuckDB path reads HANA tables through the hana extension's scan, whose column types
//! are `map_hana_type` (trex `plugins/hana/src/hana_scan.rs`): `TINYINT`/`SMALLINT` →
//! `SMALLINT`, `DECIMAL` → `DOUBLE`, `REAL` → `FLOAT`, and `DATE`, `TIME`, `SECONDDATE`,
//! `TIMESTAMP` → `VARCHAR` text, a timestamp normalised by `normalize_hana_timestamp`
//! (`YYYY-MM-DD hh:mm:ss[.fff]`, trailing fractional zeros and a bare `.` dropped). Under
//! [`Topology::TrexHanaScan`], [`DuckDb::source_view`] attaches an in-memory database as `h` and
//! makes each seeded table again as `h.probe.<table>`, every column cast to that type and text
//! form ([`trex_column`]); the probes then name `h.probe.<table>`, as a DuckDB session names the
//! tables of an attached HANA database. A probe such as `d = ts` compares `VARCHAR` with
//! `VARCHAR` on DuckDB, as it does in trex.
//!
//! The seed is written for HANA; `seed/duckdb.sql` spells HANA's types as DuckDB's nearest
//! ([`duckdb_spelling`]): `CREATE COLUMN TABLE` as `CREATE TABLE`, `TINYINT` (0 to 255) as
//! `UTINYINT`, `SECONDDATE` as `TIMESTAMP_S`, `SMALLDECIMAL` as `DECIMAL(16,6)`.
//!
//! trex's scan turns a HANA `DECIMAL` into a `DOUBLE` by hdbconnect's `BigDecimal::to_f64`. The
//! `DOUBLE` of each seeded decimal is that same conversion of its text, computed here
//! ([`decimal_f64`]) and looked up by the `h.probe` table, not DuckDB's own `CAST`.

use super::cells::{date, decimal_f64, float, time_of_day, timestamp, withheld, Cell};
use super::format::{ParamType, Topology};
use super::{Bound, Column, Executor, Rows, Table};
use duckdb::types::{TimeUnit, Value};
use polyglot_sql::expressions::{Cast, DataType, Null};
use polyglot_sql::traversal::transform_all;
use polyglot_sql::{Dialect, DialectType, Expression};
use sqlrender_core::engine::Engine;

/// The catalog the seeded tables are attached as under trex's topology (`catalog_alias` of the
/// `trex-hana-scan` pairs).
pub const TREX_ALIAS: &str = "h";

/// The DuckDB catalog of the in-memory database (where the seed is).
const MEMORY: &str = "memory";

/// The DuckDB table holding, for each seeded decimal's text, the `DOUBLE` trex's scan makes of it.
const DECIMAL_F64: &str = "h.main.decimal_f64";

/// HANA's types of the seed as DuckDB's nearest (see the module documentation): whole words
/// outside quotes, in `CREATE` statements only.
pub fn duckdb_spelling(statement: &str) -> String {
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

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// The select-list item giving column `name` of native DuckDB type `data_type` as trex's scan of
/// the HANA column shows it (`map_hana_type`, `normalize_hana_timestamp`), named as before.
pub fn trex_column(name: &str, data_type: &str) -> Result<String, String> {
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
        other => {
            return Err(format!(
                "seed column {name}: no trex mapping modelled for DuckDB {other}"
            ))
        }
    };
    Ok(format!("{e} AS {c}"))
}

/// `CAST(NULL AS type)`: a parameter's type, without its value.
fn typed_null(t: ParamType) -> Result<Expression, String> {
    let to = match t {
        ParamType::Varchar => DataType::VarChar {
            length: None,
            parenthesized_length: false,
        },
        ParamType::Int8 => DataType::TinyInt { length: None },
        ParamType::Int16 => DataType::SmallInt { length: None },
        ParamType::Int32 => DataType::Int {
            length: None,
            integer_spelling: true,
        },
        ParamType::Int64 => DataType::BigInt { length: None },
        ParamType::Float64 => DataType::Double {
            precision: None,
            scale: None,
        },
        ParamType::Int128 => {
            return Err(format!("no typed NULL for a {} parameter", t.name()))
        }
    };
    Ok(Expression::Cast(Box::new(Cast {
        this: Expression::Null(Null),
        to,
        trailing_comments: Vec::new(),
        double_colon_syntax: false,
        format: None,
        default: None,
        inferred_type: None,
    })))
}

/// `sql` with each `$n` as `CAST(NULL AS type)` of `binds[n - 1]`, for `DESCRIBE`, which binds
/// no parameters: the same column types as the prepared statement, and no value in the SQL text
/// (nor in an error quoting it).
pub fn typed_nulls(sql: &str, binds: &[Bound]) -> Result<String, String> {
    if binds.is_empty() {
        return Ok(sql.to_string());
    }
    let nulls: Vec<Expression> = binds
        .iter()
        .map(|b| typed_null(b.param_type()))
        .collect::<Result<_, _>>()?;
    let dialect = Dialect::get(DialectType::DuckDB);
    let statements = dialect.parse(sql).map_err(|e| e.to_string())?;
    let [statement] =
        <[Expression; 1]>::try_from(statements).map_err(|s| format!("{} statements", s.len()))?;
    let out = transform_all(statement, &|e| {
        Ok(match e {
            Expression::Parameter(p) => {
                match p
                    .index
                    .and_then(|i| nulls.get((i as usize).checked_sub(1)?))
                {
                    Some(null) => null.clone(),
                    None => Expression::Parameter(p),
                }
            }
            other => other,
        })
    })
    .map_err(|e| e.to_string())?;
    dialect.generate(&out).map_err(|e| e.to_string())
}

/// The value as DuckDB binds it, of the parameter's type (an error names the type only).
fn duckdb_value(b: &Bound) -> Result<Value, String> {
    let range = |t: ParamType| format!("a {} value out of range", t.name());
    Ok(match b {
        Bound::Null(_) => Value::Null,
        Bound::Text(s) => Value::Text(s.clone()),
        Bound::Float(x) => Value::Double(*x),
        Bound::Integer(t, n) => match t {
            ParamType::Int8 => Value::TinyInt(i8::try_from(*n).map_err(|_| range(*t))?),
            ParamType::Int16 => Value::SmallInt(i16::try_from(*n).map_err(|_| range(*t))?),
            ParamType::Int32 => Value::Int(i32::try_from(*n).map_err(|_| range(*t))?),
            ParamType::Int128 => Value::HugeInt(*n),
            _ => Value::BigInt(i64::try_from(*n).map_err(|_| range(*t))?),
        },
    })
}

/// A DuckDB value in its natural [`Cell`] form: a decimal with DuckDB's digits (its scale
/// kept, as `CAST(… AS VARCHAR)` writes it), a float bit for bit, a time of day as text.
pub fn duck_cell(v: &Value) -> Cell {
    match v {
        Value::Null => Cell::Null,
        Value::Boolean(b) => Cell::Bool(*b),
        Value::TinyInt(n) => Cell::Exact(n.to_string()),
        Value::SmallInt(n) => Cell::Exact(n.to_string()),
        Value::Int(n) => Cell::Exact(n.to_string()),
        Value::BigInt(n) => Cell::Exact(n.to_string()),
        Value::HugeInt(n) => Cell::Exact(n.to_string()),
        Value::UTinyInt(n) => Cell::Exact(n.to_string()),
        Value::USmallInt(n) => Cell::Exact(n.to_string()),
        Value::UInt(n) => Cell::Exact(n.to_string()),
        Value::UBigInt(n) => Cell::Exact(n.to_string()),
        Value::Decimal(d) => Cell::Exact(d.to_string()),
        Value::Float(x) => Cell::Approx(float(f64::from(*x), false)),
        Value::Double(x) => Cell::Approx(float(*x, false)),
        Value::Text(s) => Cell::Text(s.clone()),
        Value::Date32(days) => Cell::Date(date(i64::from(*days))),
        Value::Timestamp(unit, t) => Cell::Timestamp(timestamp(micros(*unit, *t))),
        Value::Time64(unit, t) => Cell::Text(time_of_day(micros(*unit, *t))),
        other => Cell::Other(format!("duckdb {other:?}")),
    }
}

fn micros(unit: TimeUnit, t: i64) -> i64 {
    match unit {
        TimeUnit::Second => t * 1_000_000,
        TimeUnit::Millisecond => t * 1_000,
        TimeUnit::Microsecond => t,
        TimeUnit::Nanosecond => t.div_euclid(1_000),
    }
}

/// The DuckDB executor (see the module documentation).
pub struct DuckDb {
    conn: duckdb::Connection,
    /// Whether `h.probe` holds trex's view of the seed ([`Executor::names`] adds `h`).
    trex: bool,
}

impl DuckDb {
    /// An empty in-memory database.
    pub fn open() -> Result<DuckDb, String> {
        let conn = duckdb::Connection::open_in_memory().map_err(|e| e.to_string())?;
        Ok(DuckDb { conn, trex: false })
    }

    /// The connection, for checks the executor does not cover.
    pub fn connection(&self) -> &duckdb::Connection {
        &self.conn
    }

    /// `(table, column, data_type)` of the seeded tables in `schema`, in table and column order.
    fn columns(
        &self,
        catalog: &str,
        schema: &str,
    ) -> Result<Vec<(String, String, String)>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT table_name, column_name, data_type FROM information_schema.columns \
                 WHERE table_catalog = ? AND table_schema = ? \
                 ORDER BY table_name, ordinal_position",
            )
            .map_err(|e| e.to_string())?;
        let rows: Vec<(String, String, String)> = stmt
            .query_map([catalog, schema], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .and_then(|rows| rows.collect())
            .map_err(|e| e.to_string())?;
        Ok(rows)
    }

    /// What HANA's catalog would be after its seed, derived from DuckDB's: unquoted (lower case)
    /// names in upper case, DuckDB types as HANA names them (see [`duckdb_spelling`]). The
    /// catalog the translations of trex's topology are made against without HANA.
    pub fn like_hana(&self) -> Vec<Table> {
        let rows = self
            .columns(MEMORY, super::format::SCHEMA)
            .unwrap_or_else(|e| panic!("DuckDB catalog: {e}"));
        as_hana(tables(rows))
    }

    /// The decimal lookup and the `h.probe` tables (see the module documentation).
    fn trex_scan(&mut self) -> Result<(), String> {
        let run = |sql: &str| {
            self.conn
                .execute_batch(sql)
                .map_err(|e| format!("DuckDB trex view: {e}\n{sql}"))
        };
        run(&format!(
            "DETACH DATABASE IF EXISTS {TREX_ALIAS}; ATTACH ':memory:' AS {TREX_ALIAS}; \
             CREATE SCHEMA {TREX_ALIAS}.probe; \
             CREATE TABLE {DECIMAL_F64} (text VARCHAR, v DOUBLE)"
        ))?;
        let columns = self.columns(MEMORY, super::format::SCHEMA)?;
        for (table, column, data_type) in &columns {
            if !data_type.starts_with("DECIMAL") {
                continue;
            }
            let (t, c) = (quote(table), quote(column));
            let sql = format!(
                "SELECT DISTINCT CAST({c} AS VARCHAR) FROM {MEMORY}.probe.{t} WHERE {c} IS NOT NULL"
            );
            let mut stmt = self.conn.prepare(&sql).map_err(|e| e.to_string())?;
            let texts: Vec<String> = stmt
                .query_map([], |r| r.get(0))
                .and_then(|rows| rows.collect())
                .map_err(|e| e.to_string())?;
            for text in texts {
                let v = decimal_f64(&text).ok_or_else(|| format!("decimal {text}: no f64"))?;
                self.conn
                    .execute(
                        &format!("INSERT INTO {DECIMAL_F64} VALUES (?, ?)"),
                        duckdb::params![text, v],
                    )
                    .map_err(|e| e.to_string())?;
            }
        }
        let mut items: Vec<(String, Vec<String>)> = Vec::new();
        for (table, column, data_type) in &columns {
            if items.last().is_none_or(|(t, _)| t != table) {
                items.push((table.clone(), Vec::new()));
            }
            let list = &mut items.last_mut().expect("pushed above").1;
            list.push(trex_column(column, data_type)?);
        }
        for (table, list) in items {
            let t = quote(&table);
            run(&format!(
                "CREATE TABLE {TREX_ALIAS}.probe.{t} AS SELECT {} FROM {MEMORY}.probe.{t}",
                list.join(", ")
            ))?;
        }
        Ok(())
    }
}

/// DuckDB's seeded tables (their native names and types, [`Executor::catalog`] before
/// [`Executor::source_view`]) as HANA's catalog would be after its seed: unquoted (lower case)
/// names in upper case, DuckDB types as HANA names them (see [`duckdb_spelling`]).
pub fn as_hana(tables: Vec<Table>) -> Vec<Table> {
    let spelled = |n: &str| {
        if n == n.to_lowercase() {
            n.to_uppercase()
        } else {
            n.to_string()
        }
    };
    let data_type = |t: &str| match t {
        "VARCHAR" => "NVARCHAR".to_string(),
        "UTINYINT" => "TINYINT".to_string(),
        "TIMESTAMP_S" => "SECONDDATE".to_string(),
        "FLOAT" => "REAL".to_string(),
        t if t.starts_with("DECIMAL") => "DECIMAL".to_string(),
        t => t.to_string(),
    };
    tables
        .into_iter()
        .map(|t| Table {
            name: spelled(&t.name),
            columns: t
                .columns
                .into_iter()
                .map(|c| Column {
                    name: spelled(&c.name),
                    target_type: data_type(&c.target_type),
                })
                .collect(),
        })
        .collect()
}

/// [`Table`]s from `(table, column, type)` rows in table and column order.
fn tables(rows: impl IntoIterator<Item = (String, String, String)>) -> Vec<Table> {
    let mut tables: Vec<Table> = Vec::new();
    for (table, name, target_type) in rows {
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

impl Executor for DuckDb {
    fn engine(&self) -> Engine {
        Engine::DuckDb
    }

    fn seed(&mut self, statements: &[String]) -> Result<(), String> {
        self.trex = false;
        self.conn
            .execute_batch(&format!(
                "USE {MEMORY}.main; DETACH DATABASE IF EXISTS {TREX_ALIAS}; \
                 DROP SCHEMA IF EXISTS {MEMORY}.probe CASCADE; CREATE SCHEMA {MEMORY}.probe; \
                 USE {MEMORY}.probe;"
            ))
            .map_err(|e| format!("DuckDB seed: {e}"))?;
        for s in statements {
            self.conn
                .execute_batch(s)
                .map_err(|e| format!("DuckDB seed: {e}\n{s}"))?;
        }
        Ok(())
    }

    fn names(&self, schema: &str, table: &str) -> Vec<String> {
        let mut names = Vec::with_capacity(3);
        if self.trex {
            names.push(TREX_ALIAS.to_string());
        }
        names.push(schema.to_string());
        names.push(table.to_string());
        names
    }

    fn catalog(&self, schema: &str) -> Vec<Table> {
        let catalog = if self.trex { TREX_ALIAS } else { MEMORY };
        tables(
            self.columns(catalog, schema)
                .unwrap_or_else(|e| panic!("DuckDB catalog: {e}")),
        )
    }

    fn query(&mut self, sql: &str, binds: &[Bound]) -> Result<Rows, String> {
        let described = typed_nulls(sql, binds).map_err(|e| format!("DESCRIBE: {e}"))?;
        let mut describe = self
            .conn
            .prepare(&format!("DESCRIBE {described}"))
            .map_err(|e| format!("DESCRIBE: {e}"))?;
        let columns: Vec<(String, String)> = describe
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .and_then(|rows| rows.collect())
            .map_err(|e| format!("DESCRIBE: {e}"))?;
        let values: Vec<Value> = binds.iter().map(duckdb_value).collect::<Result<_, _>>()?;
        let run = || -> Result<Vec<Vec<Cell>>, String> {
            let mut stmt = self.conn.prepare(sql).map_err(|e| e.to_string())?;
            let mut rows = stmt
                .query(duckdb::params_from_iter(values))
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            while let Some(row) = rows.next().map_err(|e| e.to_string())? {
                let n = row.as_ref().column_count();
                let mut cells = Vec::with_capacity(n);
                for i in 0..n {
                    let v: Value = row.get(i).map_err(|e| e.to_string())?;
                    cells.push(duck_cell(&v));
                }
                out.push(cells);
            }
            Ok(out)
        };
        let rows = run().map_err(|e| withheld(e, binds))?;
        Ok(Rows { columns, rows })
    }

    fn source_view(&mut self, topology: Topology, target: &dyn Executor) -> Result<(), String> {
        match topology {
            Topology::Native => Ok(()),
            Topology::TrexHanaScan => {
                if !matches!(target.engine(), Engine::Hana | Engine::DuckDb) {
                    return Err(format!(
                        "trex's hana scan reads HANA, not {}",
                        target.engine().slug()
                    ));
                }
                self.trex_scan()?;
                self.trex = true;
                Ok(())
            }
        }
    }
}
