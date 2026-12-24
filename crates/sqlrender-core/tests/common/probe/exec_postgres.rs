//! The PostgreSQL executor: the database of `PG_URL` (a `postgres://` URL, never printed: it holds
//! the password), the seed in schema `probe`, parameters bound as `$n`.
//!
//! A result's column types are the postgres crate's [`Type`] names (`int4`, `numeric`,
//! `timestamp`, …); a catalog's are `information_schema.columns.data_type` (`integer`,
//! `character varying`, …). Values are read in PostgreSQL's binary format ([`pg_cell`]): a
//! `numeric` with its scale's digits, a float bit for bit, a date or timestamp in [`Cell`]'s
//! form, a time of day as text.
//!
//! The seed (`seed/postgresql.sql`) holds hana.sql's rows in PostgreSQL's types; the table
//! `types` is left out (`pairs.toml` `[skip_tables] postgresql`): its SMALLINT, REAL, TIME and
//! VARCHAR(n) columns sit beside HANA's own types, and the facts leave them unverified here.

use super::cells::{date, float, time_of_day, timestamp, withheld, Cell};
use super::format::{ParamType, Topology};
use super::{Bound, Column, Executor, Rows, Table};
use postgres::types::{FromSql, ToSql, Type};
use postgres::{Client, NoTls};
use sqlrender_core::engine::Engine;
use std::cell::RefCell;
use std::fmt::Write as _;
use std::sync::{Mutex, MutexGuard};

/// The schema the seed is in.
pub const SCHEMA: &str = "probe";

/// Held by the one live PostgreSQL executor of the test process: the probes' schema is shared.
static POSTGRES: Mutex<()> = Mutex::new(());

/// Days from 1970-01-01 to 2000-01-01, PostgreSQL's epoch for `date`.
const EPOCH_DAYS: i64 = 10_957;

/// Microseconds from 1970-01-01 to 2000-01-01, PostgreSQL's epoch for `timestamp`.
const EPOCH_MICROS: i64 = EPOCH_DAYS * 86_400_000_000;

/// A connection to the PostgreSQL database of `PG_URL` (never printed: it holds the password).
pub fn pg_connect() -> Client {
    let url = std::env::var("PG_URL").expect("PG_URL must be set");
    Client::connect(&url, NoTls).unwrap_or_else(|e| panic!("connect to PG_URL: {}", pg_error(&e)))
}

/// A PostgreSQL error as `[SQLSTATE] message` when the server sent one (so that
/// [`withheld`] keeps its code), else the client's text.
pub fn pg_error(e: &postgres::Error) -> String {
    match e.as_db_error() {
        Some(db) => format!("[{}] {}", db.code().code(), db.message()),
        None => e.to_string(),
    }
}

/// A value's bytes in PostgreSQL's binary format, of any type.
struct Raw(Vec<u8>);

impl<'a> FromSql<'a> for Raw {
    fn from_sql(
        _ty: &Type,
        raw: &'a [u8],
    ) -> Result<Raw, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Raw(raw.to_vec()))
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }
}

/// The digits of a `numeric` in binary format (base-10000 words after `ndigits`, `weight`,
/// `sign`, `dscale`), with `dscale` fractional digits as PostgreSQL writes it. `None` for `NaN`,
/// an infinity or a malformed value.
pub fn numeric(b: &[u8]) -> Option<String> {
    let word = |i: usize| -> Option<u16> {
        let pair: [u8; 2] = b.get(i..i + 2)?.try_into().ok()?;
        Some(u16::from_be_bytes(pair))
    };
    let ndigits = usize::from(word(0)?);
    let weight = i32::from(word(2)? as i16);
    let negative = match word(4)? {
        0x0000 => false,
        0x4000 => true,
        _ => return None,
    };
    let dscale = usize::from(word(6)?);
    if b.len() != 8 + 2 * ndigits {
        return None;
    }
    // The base-10000 digit at position `i` (0 is the first stored one), zero outside them.
    let digit = |i: i32| -> u16 {
        usize::try_from(i)
            .ok()
            .filter(|i| *i < ndigits)
            .and_then(|i| word(8 + 2 * i))
            .unwrap_or(0)
    };
    let mut int = String::new();
    for i in 0..=weight {
        if int.is_empty() {
            int = digit(i).to_string();
        } else {
            let _ = write!(int, "{:04}", digit(i));
        }
    }
    if int.is_empty() {
        int.push('0');
    }
    let mut frac = String::new();
    let mut i = weight + 1;
    while frac.len() < dscale {
        let _ = write!(frac, "{:04}", digit(i));
        i += 1;
    }
    frac.truncate(dscale);
    let sign = if negative { "-" } else { "" };
    Some(if frac.is_empty() {
        format!("{sign}{int}")
    } else {
        format!("{sign}{int}.{frac}")
    })
}

fn be<const N: usize>(b: &[u8]) -> Option<[u8; N]> {
    b.try_into().ok()
}

/// A PostgreSQL value (binary format, `None` for `NULL`) of type `ty` in its natural [`Cell`]
/// form. A type not modelled here, or a value without a normal form (an infinite date, a `NaN`
/// numeric), is [`Cell::Other`] naming the type only.
pub fn pg_cell(ty: &Type, raw: Option<&[u8]>) -> Cell {
    let Some(b) = raw else {
        return Cell::Null;
    };
    let builtin = ty.schema() == "pg_catalog";
    let cell = match ty.name() {
        _ if !builtin => None,
        "bool" => match b {
            [0] => Some(Cell::Bool(false)),
            [1] => Some(Cell::Bool(true)),
            _ => None,
        },
        "int2" => be(b).map(|a| Cell::Exact(i16::from_be_bytes(a).to_string())),
        "int4" => be(b).map(|a| Cell::Exact(i32::from_be_bytes(a).to_string())),
        "int8" => be(b).map(|a| Cell::Exact(i64::from_be_bytes(a).to_string())),
        "numeric" => numeric(b).map(Cell::Exact),
        "float4" => be(b).map(|a| Cell::Approx(float(f64::from(f32::from_be_bytes(a)), false))),
        "float8" => be(b).map(|a| Cell::Approx(float(f64::from_be_bytes(a), false))),
        "text" | "varchar" | "bpchar" | "name" => {
            String::from_utf8(b.to_vec()).ok().map(Cell::Text)
        }
        "date" => be(b)
            .map(i32::from_be_bytes)
            .filter(|d| *d != i32::MAX && *d != i32::MIN)
            .map(|d| Cell::Date(date(i64::from(d) + EPOCH_DAYS))),
        "timestamp" => be(b)
            .map(i64::from_be_bytes)
            .filter(|t| *t != i64::MAX && *t != i64::MIN)
            .and_then(|t| t.checked_add(EPOCH_MICROS))
            .map(|t| Cell::Timestamp(timestamp(t))),
        "time" => be(b).map(|a| Cell::Text(time_of_day(i64::from_be_bytes(a)))),
        _ => None,
    };
    cell.unwrap_or_else(|| Cell::Other(format!("postgresql {}", ty.name())))
}

/// The PostgreSQL type a parameter of type `t` is prepared with (no 1-byte integer: `int8` is
/// `int2`). An error names the type only.
fn pg_type(t: ParamType) -> Result<Type, String> {
    Ok(match t {
        ParamType::Varchar => Type::VARCHAR,
        ParamType::Int8 | ParamType::Int16 => Type::INT2,
        ParamType::Int32 => Type::INT4,
        ParamType::Int64 => Type::INT8,
        ParamType::Float64 => Type::FLOAT8,
        ParamType::Int128 => {
            return Err(format!(
                "a {} parameter: PostgreSQL binds no such integer",
                t.name()
            ))
        }
    })
}

/// The value as the postgres crate binds it, of [`pg_type`]'s type (an error names the type
/// only).
fn pg_value(b: &Bound) -> Result<Box<dyn ToSql + Sync>, String> {
    let range = |t: ParamType| format!("a {} value out of range", t.name());
    pg_type(b.param_type())?;
    let value: Box<dyn ToSql + Sync> = match b {
        Bound::Null(t) => match t {
            ParamType::Varchar => Box::new(None::<String>),
            ParamType::Int8 | ParamType::Int16 => Box::new(None::<i16>),
            ParamType::Int32 => Box::new(None::<i32>),
            ParamType::Float64 => Box::new(None::<f64>),
            _ => Box::new(None::<i64>),
        },
        Bound::Text(s) => Box::new(s.clone()),
        Bound::Float(x) => Box::new(*x),
        Bound::Integer(t, n) => match t {
            ParamType::Int8 | ParamType::Int16 => {
                Box::new(i16::try_from(*n).map_err(|_| range(*t))?)
            }
            ParamType::Int32 => Box::new(i32::try_from(*n).map_err(|_| range(*t))?),
            _ => Box::new(i64::try_from(*n).map_err(|_| range(*t))?),
        },
    };
    Ok(value)
}

/// The PostgreSQL executor (see the module documentation).
pub struct Postgres {
    client: RefCell<Client>,
    _held: MutexGuard<'static, ()>,
}

impl Postgres {
    /// Connects to `PG_URL` (panics if that fails), once no other PostgreSQL executor of this
    /// process lives.
    pub fn connect() -> Postgres {
        let held = POSTGRES.lock().unwrap_or_else(|p| p.into_inner());
        Postgres {
            client: RefCell::new(pg_connect()),
            _held: held,
        }
    }

    /// Runs `sql` prepared with `types`, binding `params`.
    fn run(
        &mut self,
        sql: &str,
        types: &[Type],
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<Rows, String> {
        let client = self.client.get_mut();
        let stmt = client.prepare_typed(sql, types).map_err(|e| pg_error(&e))?;
        let columns: Vec<(String, String)> = stmt
            .columns()
            .iter()
            .map(|c| (c.name().to_string(), c.type_().name().to_string()))
            .collect();
        let found = client.query(&stmt, params).map_err(|e| pg_error(&e))?;
        let mut rows = Vec::with_capacity(found.len());
        for row in &found {
            let mut cells = Vec::with_capacity(row.len());
            for (i, column) in row.columns().iter().enumerate() {
                let raw: Option<Raw> = row.try_get(i).map_err(|e| pg_error(&e))?;
                cells.push(pg_cell(
                    column.type_(),
                    raw.as_ref().map(|r| r.0.as_slice()),
                ));
            }
            rows.push(cells);
        }
        Ok(Rows { columns, rows })
    }
}

impl Executor for Postgres {
    fn engine(&self) -> Engine {
        Engine::PostgreSql
    }

    fn seed(&mut self, statements: &[String]) -> Result<(), String> {
        let client = self.client.get_mut();
        client
            .batch_execute(&format!(
                "DROP SCHEMA IF EXISTS {SCHEMA} CASCADE; CREATE SCHEMA {SCHEMA}; \
                 SET search_path TO {SCHEMA}"
            ))
            .map_err(|e| format!("PostgreSQL seed: {}", pg_error(&e)))?;
        for s in statements {
            client
                .batch_execute(s)
                .map_err(|e| format!("PostgreSQL seed: {}\n{s}", pg_error(&e)))?;
        }
        Ok(())
    }

    fn names(&self, schema: &str, table: &str) -> Vec<String> {
        // An unquoted (lower-case) name is PostgreSQL's as written.
        vec![schema.to_string(), table.to_string()]
    }

    fn catalog(&self, schema: &str) -> Vec<Table> {
        let rows = self
            .client
            .borrow_mut()
            .query(
                "SELECT table_name::text, column_name::text, data_type::text \
                 FROM information_schema.columns WHERE table_schema::text = $1 \
                 ORDER BY table_name, ordinal_position",
                &[&schema],
            )
            .unwrap_or_else(|e| panic!("information_schema.columns: {}", pg_error(&e)));
        let mut tables: Vec<Table> = Vec::new();
        for row in rows {
            let (table, name, target_type): (String, String, String) =
                (row.get(0), row.get(1), row.get(2));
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
        let types: Vec<Type> = binds
            .iter()
            .map(|b| pg_type(b.param_type()))
            .collect::<Result<_, _>>()?;
        let values: Vec<Box<dyn ToSql + Sync>> =
            binds.iter().map(pg_value).collect::<Result<_, _>>()?;
        let params: Vec<&(dyn ToSql + Sync)> = values.iter().map(|v| v.as_ref()).collect();
        self.run(sql, &types, &params)
            .map_err(|e| withheld(e, binds))
    }

    fn source_view(&mut self, topology: Topology, _target: &dyn Executor) -> Result<(), String> {
        match topology {
            Topology::Native => Ok(()),
            Topology::TrexHanaScan => {
                Err("PostgreSQL is not a source under trex's topology".into())
            }
        }
    }
}
