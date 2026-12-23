//! The SQL Server executor: the server of `MSSQL_URL` (an ADO.NET connection string, never
//! printed: it holds the password), database `sqlrender_probe` (created with collation
//! `SQL_Latin1_General_CP1_CI_AS`, the server default), the seed in schema `probe`, each `?`
//! bound as `@Pn` (`sp_executesql`, as tiberius sends parameters).
//!
//! A result's column types are tiberius's [`ColumnType`](tiberius::ColumnType) names (`Int4`,
//! `Numericn`, `NVarchar`, …); a catalog's are composed from `INFORMATION_SCHEMA.COLUMNS`
//! (`int`, `decimal(10,2)`, `nvarchar(50)`, `nvarchar(max)`, `datetime2(6)`), the spelling
//! `SQLSERVER`'s `column_type` reads. Values are read as tiberius decodes them ([`mssql_cell`]):
//! a decimal with its scale's digits, a float bit for bit, a date or `DATETIME2` in [`Cell`]'s
//! form, a time of day as text.
//!
//! The seed (`seed/sqlserver.sql`) holds hana.sql's rows in SQL Server's types (`NVARCHAR`
//! text, `N'…'` literals); the table `types` is left out (`pairs.toml`
//! `[skip_tables] sqlserver`): its SMALLINT, REAL, TIME and VARCHAR(n) columns sit beside
//! HANA's own types, and the facts leave them unverified here.

use super::cells::{date, float, time_of_day, timestamp, withheld, Cell};
use super::format::{ParamType, Topology};
use super::{Bound, Column, Executor, Rows, Table};
use sqlrender_core::engine::Engine;
use std::cell::RefCell;
use std::sync::{Mutex, MutexGuard};
use tiberius::{Client, ColumnData, Config, ToSql};
use tokio::net::TcpStream;
use tokio::runtime::Runtime;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

/// The schema the seed is in.
pub const SCHEMA: &str = "probe";

/// The database the probes run in.
const DATABASE: &str = "sqlrender_probe";

/// Held by the one live SQL Server executor of the test process: the probes' schema is shared.
static SQLSERVER: Mutex<()> = Mutex::new(());

/// Days from 0001-01-01 (SQL Server's `DATE` epoch) to 1970-01-01.
const DATE_EPOCH: i64 = 719_162;

/// The session options every statement runs under (the ODBC and JDBC drivers' defaults; a
/// TDS client without them gets the server's, which leave `ARITHABORT` off).
const SESSION: &str = "SET ANSI_NULLS ON; SET ANSI_PADDING ON; SET ANSI_WARNINGS ON; \
                       SET ARITHABORT ON; SET CONCAT_NULL_YIELDS_NULL ON; \
                       SET QUOTED_IDENTIFIER ON; SET NUMERIC_ROUNDABORT OFF";

type Conn = Client<Compat<TcpStream>>;

/// A SQL Server error as `[number] message` when the server sent one (so that [`withheld`]
/// keeps its number), else the client's text.
pub fn mssql_error(e: &tiberius::error::Error) -> String {
    match e {
        tiberius::error::Error::Server(t) => format!("[{}] {}", t.code(), t.message()),
        other => other.to_string(),
    }
}

/// A connection to `MSSQL_URL` (never printed), in `database` if given.
async fn mssql_connect(database: Option<&str>) -> Result<Conn, String> {
    let url = std::env::var("MSSQL_URL").map_err(|_| "MSSQL_URL must be set".to_string())?;
    // The parse error is not shown: it may quote the string.
    let mut config = Config::from_ado_string(&url).map_err(|_| "parse MSSQL_URL".to_string())?;
    if let Some(db) = database {
        config.database(db);
    }
    let tcp = TcpStream::connect(config.get_addr())
        .await
        .map_err(|e| format!("connect to MSSQL_URL: {}", e.kind()))?;
    tcp.set_nodelay(true)
        .map_err(|e| format!("connect to MSSQL_URL: {}", e.kind()))?;
    let mut client = Client::connect(config, tcp.compat_write())
        .await
        .map_err(|e| format!("log in to MSSQL_URL: {}", mssql_error(&e)))?;
    batch(&mut client, SESSION).await?;
    Ok(client)
}

/// Runs `sql` (no parameters), discarding any rows.
async fn batch(client: &mut Conn, sql: &str) -> Result<(), String> {
    client
        .simple_query(sql)
        .await
        .map_err(|e| mssql_error(&e))?
        .into_results()
        .await
        .map_err(|e| mssql_error(&e))?;
    Ok(())
}

/// `sql` with each `?` outside string literals, quoted names and comments written `@Pk` (`k`
/// counting from 1), as tiberius binds the `k`-th parameter.
pub fn numbered(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len() + 8);
    let mut k = 0;
    let mut chars = sql.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' | '"' | '[' => {
                let close = if c == '[' { ']' } else { c };
                out.push(c);
                while let Some(d) = chars.next() {
                    out.push(d);
                    if d == close {
                        // A doubled closing character is one inside the literal or name.
                        if chars.peek() == Some(&close) {
                            out.push(chars.next().expect("peeked"));
                        } else {
                            break;
                        }
                    }
                }
            }
            '-' if chars.peek() == Some(&'-') => {
                out.push(c);
                for d in chars.by_ref() {
                    out.push(d);
                    if d == '\n' {
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                out.push(c);
                out.push(chars.next().expect("peeked"));
                let mut last = ' ';
                for d in chars.by_ref() {
                    out.push(d);
                    if last == '*' && d == '/' {
                        break;
                    }
                    last = d;
                }
            }
            '?' => {
                k += 1;
                out.push_str(&format!("@P{k}"));
            }
            c => out.push(c),
        }
    }
    out
}

/// A `DATETIME2` or `TIME` value of `increments` units of 10^-`scale` seconds, in 100 ns
/// units (SQL Server's finest).
pub fn hundred_nanos(increments: u64, scale: u8) -> Option<i64> {
    let n = i64::try_from(increments).ok()?;
    match scale {
        0..=7 => n.checked_mul(10i64.pow(u32::from(7 - scale))),
        _ => None,
    }
}

/// A timestamp of `days` since 1970 and `units` of 100 ns since midnight in [`Cell`]'s form:
/// microseconds, and a seventh digit where it is not zero.
pub fn timestamp_text(days: i64, units: i64) -> String {
    let micros = days * 86_400_000_000 + units / 10;
    let mut s = timestamp(micros);
    if units % 10 != 0 {
        s.push(char::from(b'0' + (units % 10) as u8));
    }
    s
}

/// A decimal of `value` units of 10^-`scale`, with `scale` fractional digits.
pub fn decimal_text(value: i128, scale: u8) -> String {
    let digits = value.unsigned_abs().to_string();
    let scale = usize::from(scale);
    let padded = format!("{digits:0>width$}", width = scale + 1);
    let (int, frac) = padded.split_at(padded.len() - scale);
    let sign = if value < 0 { "-" } else { "" };
    if frac.is_empty() {
        format!("{sign}{int}")
    } else {
        format!("{sign}{int}.{frac}")
    }
}

/// A SQL Server value as tiberius decodes it, in its natural [`Cell`] form. A type not modelled
/// here (`DATETIME`, `SMALLDATETIME`, `DATETIMEOFFSET`, binary, …), or a time finer than a
/// microsecond, is [`Cell::Other`] naming the type only.
pub fn mssql_cell(v: &ColumnData<'_>) -> Cell {
    let other = |name: &str| Cell::Other(format!("sqlserver {name}"));
    match v {
        ColumnData::U8(x) => x.map_or(Cell::Null, |x| Cell::Exact(x.to_string())),
        ColumnData::I16(x) => x.map_or(Cell::Null, |x| Cell::Exact(x.to_string())),
        ColumnData::I32(x) => x.map_or(Cell::Null, |x| Cell::Exact(x.to_string())),
        ColumnData::I64(x) => x.map_or(Cell::Null, |x| Cell::Exact(x.to_string())),
        ColumnData::F32(x) => x.map_or(Cell::Null, |x| Cell::Approx(float(f64::from(x), false))),
        ColumnData::F64(x) => x.map_or(Cell::Null, |x| Cell::Approx(float(x, false))),
        ColumnData::Bit(x) => x.map_or(Cell::Null, Cell::Bool),
        ColumnData::String(x) => x.as_ref().map_or(Cell::Null, |s| Cell::Text(s.to_string())),
        ColumnData::Numeric(x) => x.map_or(Cell::Null, |n| {
            Cell::Exact(decimal_text(n.value(), n.scale()))
        }),
        ColumnData::Date(x) => x.map_or(Cell::Null, |d| {
            Cell::Date(date(i64::from(d.days()) - DATE_EPOCH))
        }),
        ColumnData::DateTime2(x) => x.map_or(Cell::Null, |d| {
            let t = d.time();
            match hundred_nanos(t.increments(), t.scale()) {
                Some(units) => Cell::Timestamp(timestamp_text(
                    i64::from(d.date().days()) - DATE_EPOCH,
                    units,
                )),
                None => other("datetime2"),
            }
        }),
        ColumnData::Time(x) => x.map_or(Cell::Null, |t| {
            match hundred_nanos(t.increments(), t.scale()) {
                Some(units) if units % 10 == 0 => Cell::Text(time_of_day(units / 10)),
                _ => other("time"),
            }
        }),
        ColumnData::Guid(x) => x.map_or(Cell::Null, |_| other("uniqueidentifier")),
        ColumnData::Binary(x) => x.as_ref().map_or(Cell::Null, |_| other("binary")),
        ColumnData::Xml(x) => x.as_ref().map_or(Cell::Null, |_| other("xml")),
        ColumnData::DateTime(x) => x.map_or(Cell::Null, |_| other("datetime")),
        ColumnData::SmallDateTime(x) => x.map_or(Cell::Null, |_| other("smalldatetime")),
        ColumnData::DateTimeOffset(x) => x.map_or(Cell::Null, |_| other("datetimeoffset")),
    }
}

/// The value as tiberius binds it (no 1-byte signed integer: `int8` is a `SMALLINT`). An error
/// names the type only.
fn mssql_value(b: &Bound) -> Result<Box<dyn ToSql>, String> {
    let range = |t: ParamType| format!("a {} value out of range", t.name());
    let value: Box<dyn ToSql> = match b {
        Bound::Null(t) => match t {
            ParamType::Varchar => Box::new(None::<String>),
            ParamType::Int8 | ParamType::Int16 => Box::new(None::<i16>),
            ParamType::Int32 => Box::new(None::<i32>),
            ParamType::Int64 => Box::new(None::<i64>),
            ParamType::Float64 => Box::new(None::<f64>),
            ParamType::Int128 => return Err(no_int128()),
        },
        Bound::Text(s) => Box::new(s.clone()),
        Bound::Float(x) => Box::new(*x),
        Bound::Integer(t, n) => match t {
            ParamType::Int8 | ParamType::Int16 => {
                Box::new(i16::try_from(*n).map_err(|_| range(*t))?)
            }
            ParamType::Int32 => Box::new(i32::try_from(*n).map_err(|_| range(*t))?),
            ParamType::Int64 => Box::new(i64::try_from(*n).map_err(|_| range(*t))?),
            _ => return Err(no_int128()),
        },
    };
    Ok(value)
}

fn no_int128() -> String {
    format!(
        "a {} parameter: SQL Server binds no such integer",
        ParamType::Int128.name()
    )
}

/// The SQL Server executor (see the module documentation).
pub struct SqlServer {
    // Dropped in this order: the connection before its runtime, both before the guard.
    client: RefCell<Conn>,
    rt: Runtime,
    _held: MutexGuard<'static, ()>,
}

impl SqlServer {
    /// Connects to `MSSQL_URL` (panics if that fails, without the string), creating database
    /// `sqlrender_probe` if it is missing, once no other SQL Server executor of this process
    /// lives.
    pub fn connect() -> SqlServer {
        let held = SQLSERVER.lock().unwrap_or_else(|p| p.into_inner());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
            .expect("a tokio runtime");
        let client = rt
            .block_on(async {
                let mut admin = mssql_connect(None).await?;
                batch(
                    &mut admin,
                    &format!(
                        "IF DB_ID(N'{DATABASE}') IS NULL \
                         CREATE DATABASE {DATABASE} COLLATE SQL_Latin1_General_CP1_CI_AS"
                    ),
                )
                .await?;
                drop(admin);
                mssql_connect(Some(DATABASE)).await
            })
            .unwrap_or_else(|e| panic!("SQL Server: {e}"));
        SqlServer {
            client: RefCell::new(client),
            rt,
            _held: held,
        }
    }

    /// Runs `sql` (its `?` numbered), binding `params`.
    fn run(&self, sql: &str, params: &[&dyn ToSql]) -> Result<Rows, String> {
        let sql = numbered(sql);
        let mut client = self.client.borrow_mut();
        self.rt.block_on(async {
            let mut stream = client
                .query(sql.as_str(), params)
                .await
                .map_err(|e| mssql_error(&e))?;
            let columns: Vec<(String, String)> = stream
                .columns()
                .await
                .map_err(|e| mssql_error(&e))?
                .unwrap_or(&[])
                .iter()
                .map(|c| (c.name().to_string(), format!("{:?}", c.column_type())))
                .collect();
            let found = stream
                .into_first_result()
                .await
                .map_err(|e| mssql_error(&e))?;
            let rows = found
                .iter()
                .map(|row| row.cells().map(|(_, v)| mssql_cell(v)).collect())
                .collect();
            Ok::<Rows, String>(Rows { columns, rows })
        })
    }
}

impl Executor for SqlServer {
    fn engine(&self) -> Engine {
        Engine::SqlServer
    }

    fn seed(&mut self, statements: &[String]) -> Result<(), String> {
        let client = self.client.get_mut();
        // Every table of the schema dropped, then the schema (T-SQL has no `CASCADE`).
        let reset = format!(
            "DECLARE @drop NVARCHAR(MAX) = N''; \
             SELECT @drop = @drop + N'DROP TABLE {SCHEMA}.' + QUOTENAME(t.name) + N'; ' \
             FROM sys.tables AS t WHERE t.schema_id = SCHEMA_ID(N'{SCHEMA}'); \
             EXEC sp_executesql @drop; \
             IF SCHEMA_ID(N'{SCHEMA}') IS NOT NULL DROP SCHEMA {SCHEMA}; \
             EXEC (N'CREATE SCHEMA {SCHEMA}')"
        );
        self.rt
            .block_on(batch(client, &reset))
            .map_err(|e| format!("SQL Server seed: {e}"))?;
        for s in statements {
            self.rt
                .block_on(batch(client, s))
                .map_err(|e| format!("SQL Server seed: {e}\n{s}"))?;
        }
        Ok(())
    }

    fn names(&self, schema: &str, table: &str) -> Vec<String> {
        // Names match ignoring case (the database's collation): as written.
        vec![schema.to_string(), table.to_string()]
    }

    fn catalog(&self, schema: &str) -> Vec<Table> {
        let sql = "SELECT TABLE_NAME, COLUMN_NAME, \
                   CASE WHEN DATA_TYPE IN ('decimal', 'numeric') \
                          THEN DATA_TYPE + '(' + CAST(NUMERIC_PRECISION AS VARCHAR(5)) + ',' \
                               + CAST(NUMERIC_SCALE AS VARCHAR(5)) + ')' \
                        WHEN DATA_TYPE IN ('varchar', 'nvarchar', 'char', 'nchar') \
                          THEN DATA_TYPE + '(' + CASE WHEN CHARACTER_MAXIMUM_LENGTH = -1 \
                               THEN 'max' \
                               ELSE CAST(CHARACTER_MAXIMUM_LENGTH AS VARCHAR(10)) END + ')' \
                        WHEN DATA_TYPE IN ('datetime2', 'time') \
                          THEN DATA_TYPE + '(' + CAST(DATETIME_PRECISION AS VARCHAR(5)) + ')' \
                        ELSE DATA_TYPE END \
                   FROM INFORMATION_SCHEMA.COLUMNS WHERE TABLE_SCHEMA = @P1 \
                   ORDER BY TABLE_NAME, ORDINAL_POSITION";
        let mut client = self.client.borrow_mut();
        let found = self
            .rt
            .block_on(async {
                client
                    .query(sql, &[&schema])
                    .await?
                    .into_first_result()
                    .await
            })
            .unwrap_or_else(|e| panic!("INFORMATION_SCHEMA.COLUMNS: {}", mssql_error(&e)));
        let mut tables: Vec<Table> = Vec::new();
        for row in &found {
            let text = |i: usize| -> String {
                row.get::<&str, usize>(i)
                    .map(str::to_string)
                    .unwrap_or_default()
            };
            let (table, name, target_type) = (text(0), text(1), text(2));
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
        let values: Vec<Box<dyn ToSql>> =
            binds.iter().map(mssql_value).collect::<Result<_, _>>()?;
        let params: Vec<&dyn ToSql> = values.iter().map(|v| v.as_ref()).collect();
        self.run(sql, &params).map_err(|e| withheld(e, binds))
    }

    fn source_view(&mut self, topology: Topology, _target: &dyn Executor) -> Result<(), String> {
        match topology {
            Topology::Native => Ok(()),
            Topology::TrexHanaScan => {
                Err("SQL Server is not a source under trex's topology".into())
            }
        }
    }
}
