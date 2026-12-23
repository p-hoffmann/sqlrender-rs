//! The Oracle executor: the database of `ORACLE_URL` (`oracle://<user>:<password>@<host>:<port>/
//! <service>`, never printed: it holds the password), connected as user `PROBE`, whose own
//! schema holds the seed (an Oracle schema is a user: `gvenzl/oracle-free` with
//! `APP_USER=probe`). Parameters are bound as `:1`, `:2`, … in the order they appear
//! ([`markers`]).
//!
//! A result's column types are oracle-rs's [`OracleType`](oracle_rs::OracleType) names
//! (`Number`, `Varchar`, `Date`, …); a catalog's are composed from `ALL_TAB_COLUMNS`
//! (`NUMBER(9,0)`, `NUMBER`, `VARCHAR2(50)`, `BINARY_DOUBLE`, `DATE`, `TIMESTAMP(6)`), the
//! spelling `ORACLE`'s `column_type` reads. Values are read as oracle-rs decodes them
//! ([`oracle_cell`]): a `NUMBER` with its digits, a `BINARY_DOUBLE` bit for bit, a `DATE` as
//! the timestamp it is (Oracle's `DATE` holds a time of day), a `TIMESTAMP` to the microsecond.
//!
//! The seed (`seed/oracle.sql`) holds hana.sql's rows in Oracle's types; Oracle stores the empty
//! text `''` as `NULL`, so its rows holding `''` hold `NULL`. The table of HANA-only types is
//! left out (`pairs.toml` `[skip_tables] oracle`). Only the tables the seed creates are dropped
//! before it runs.

use super::cells::{float, withheld, Cell};
use super::format::{ParamType, Topology};
use super::{Bound, Column, Executor, Rows, Table};
use oracle_rs::{Config, Connection, Value};
use sqlrender_core::engine::Engine;
use std::sync::{Mutex, MutexGuard};
use tokio::runtime::Runtime;

/// The schema the seed is in: the user's own (`ORACLE_URL`'s user must be `probe`).
pub const SCHEMA: &str = "PROBE";

/// Held by the one live Oracle executor of the test process: the probes' schema is shared.
static ORACLE: Mutex<()> = Mutex::new(());

/// The rows fetched per round trip after the first.
const FETCH: u32 = 100;

/// An Oracle error as `[ORA-nnnnn] message` (so that [`withheld`] keeps its code), else the
/// client's text.
pub fn oracle_error(e: &oracle_rs::Error) -> String {
    match e {
        oracle_rs::Error::OracleError { code, message } => {
            format!("[ORA-{code:05}] {}", message.trim_end())
        }
        other => other.to_string(),
    }
}

/// `ORACLE_URL`'s parts as oracle-rs's [`Config`]; `None` where it is not
/// `oracle://<user>:<password>@<host>:<port>/<service>` (the text is never shown).
pub fn oracle_config(url: &str) -> Option<Config> {
    let rest = url.strip_prefix("oracle://")?;
    let (auth, addr) = rest.rsplit_once('@')?;
    let (user, password) = auth.split_once(':')?;
    let (host_port, service) = addr.split_once('/')?;
    let (host, port) = host_port.rsplit_once(':')?;
    Some(Config::new(
        host,
        port.parse().ok()?,
        service,
        user,
        password,
    ))
}

/// How Oracle spells a seeded name: an unquoted (lower-case) name in upper case, a quoted one
/// as it is.
pub fn spelled(name: &str) -> String {
    if name == name.to_lowercase() {
        name.to_uppercase()
    } else {
        name.to_string()
    }
}

/// The name Oracle stores for the table a seed statement `CREATE TABLE <name> (…)` creates
/// (`nums`: `NUMS`; `"Mixed"`: `Mixed`); `None` for another statement.
pub fn created_table(statement: &str) -> Option<String> {
    let rest = statement.trim_start();
    let head = rest.get(..13)?;
    if !head.eq_ignore_ascii_case("CREATE TABLE ") {
        return None;
    }
    let name = rest[13..].trim_start();
    if let Some(quoted) = name.strip_prefix('"') {
        return quoted.split_once('"').map(|(n, _)| n.to_string());
    }
    let end = name
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(name.len());
    (end > 0).then(|| name[..end].to_ascii_uppercase())
}

/// `sql` with its parameter markers outside string literals, quoted names and comments written
/// `:1`, `:2`, … in the order they appear (Oracle binds a statement's markers by position, a
/// name used twice included), and for each the probe parameter (from 0) it binds: a `?` the
/// next one, `:n` or `$n` parameter `n`. `Err` for `?` mixed with numbered markers, or a number
/// past `params`.
pub fn markers(sql: &str, params: usize) -> Result<(String, Vec<usize>), String> {
    let mut out = String::with_capacity(sql.len() + 8);
    let mut order: Vec<usize> = Vec::new();
    let (mut question, mut numbered) = (false, false);
    let mut chars = sql.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' | '"' => {
                out.push(c);
                while let Some(d) = chars.next() {
                    out.push(d);
                    if d == c {
                        // A doubled quote is one inside the literal or name.
                        if chars.peek() == Some(&c) {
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
                question = true;
                order.push(order.len());
                out.push_str(&format!(":{}", order.len()));
            }
            ':' | '$' if chars.peek().is_some_and(char::is_ascii_digit) => {
                let mut digits = String::new();
                while let Some(d) = chars.peek().copied().filter(char::is_ascii_digit) {
                    digits.push(d);
                    chars.next();
                }
                let n: usize = digits
                    .parse()
                    .map_err(|_| "a parameter number out of range".to_string())?;
                if n == 0 || n > params {
                    return Err(format!("parameter {n} of {params}"));
                }
                numbered = true;
                order.push(n - 1);
                out.push_str(&format!(":{}", order.len()));
            }
            c => out.push(c),
        }
    }
    if question && numbered {
        return Err("both ? and numbered parameters".to_string());
    }
    if question && order.len() > params {
        return Err(format!("{} markers for {params} parameters", order.len()));
    }
    Ok((out, order))
}

/// A timestamp of `(year, month, day, hour, minute, second, microsecond)` in [`Cell`]'s form;
/// `None` for a year outside 1 to 9999.
pub fn timestamp_text(
    (y, mo, d, h, mi, s, micros): (i32, u8, u8, u8, u8, u8, u32),
) -> Option<String> {
    (1..=9999)
        .contains(&y)
        .then(|| format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}.{micros:06}"))
}

/// An Oracle value as oracle-rs decodes it, in its natural [`Cell`] form. A `DATE` is a
/// [`Cell::Timestamp`] (it holds a time of day; one at midnight equals a date). A value not
/// modelled here (a time zone's timestamp, a LOB, binary, …) is [`Cell::Other`] naming its kind
/// only.
pub fn oracle_cell(v: &Value) -> Cell {
    let other = |name: &str| Cell::Other(format!("oracle {name}"));
    match v {
        Value::Null => Cell::Null,
        Value::String(s) => Cell::Text(s.clone()),
        Value::Integer(i) => Cell::Exact(i.to_string()),
        Value::Number(n) if n.is_max_negative => other("NUMBER -1e126"),
        Value::Number(n) => Cell::Exact(n.value.clone()),
        Value::Float(x) => Cell::Approx(float(*x, false)),
        Value::Boolean(b) => Cell::Bool(*b),
        Value::Date(d) => {
            match timestamp_text((d.year, d.month, d.day, d.hour, d.minute, d.second, 0)) {
                Some(ts) => Cell::Timestamp(ts),
                None => other("DATE"),
            }
        }
        Value::Timestamp(t) if t.tz_hour_offset != 0 || t.tz_minute_offset != 0 => {
            other("TIMESTAMP WITH TIME ZONE")
        }
        Value::Timestamp(t) => {
            match timestamp_text((
                t.year,
                t.month,
                t.day,
                t.hour,
                t.minute,
                t.second,
                t.microsecond,
            )) {
                Some(ts) => Cell::Timestamp(ts),
                None => other("TIMESTAMP"),
            }
        }
        Value::Bytes(_) => other("RAW"),
        Value::Lob(_) => other("LOB"),
        _ => other("value"),
    }
}

/// The value as oracle-rs binds it. An error names the type only.
fn oracle_value(b: &Bound) -> Result<Value, String> {
    Ok(match b {
        Bound::Null(ParamType::Int128) | Bound::Integer(ParamType::Int128, _) => {
            return Err(format!(
                "a {} parameter: Oracle binds no such integer",
                ParamType::Int128.name()
            ))
        }
        Bound::Null(_) => Value::Null,
        Bound::Text(s) => Value::String(s.clone()),
        Bound::Float(x) => Value::Float(*x),
        Bound::Integer(t, n) => Value::Integer(
            i64::try_from(*n).map_err(|_| format!("a {} value out of range", t.name()))?,
        ),
    })
}

/// The composed type name of a column of `ALL_TAB_COLUMNS` (`DATA_TYPE`, `DATA_PRECISION`,
/// `DATA_SCALE`, `CHAR_LENGTH`): `NUMBER(p,s)`, `NUMBER(*,s)` or `NUMBER`, `VARCHAR2(n)` (in
/// characters or bytes, as declared), every other type as Oracle names it (`DATE`,
/// `TIMESTAMP(6)`, `BINARY_DOUBLE`).
pub fn catalog_type(
    data_type: &str,
    precision: Option<i64>,
    scale: Option<i64>,
    chars: Option<i64>,
) -> String {
    match data_type {
        "NUMBER" => match (precision, scale) {
            (Some(p), Some(s)) => format!("NUMBER({p},{s})"),
            (None, Some(s)) => format!("NUMBER(*,{s})"),
            _ => "NUMBER".to_string(),
        },
        "VARCHAR2" | "NVARCHAR2" | "CHAR" | "NCHAR" => match chars {
            Some(n) => format!("{data_type}({n})"),
            None => data_type.to_string(),
        },
        other => other.to_string(),
    }
}

/// The Oracle executor (see the module documentation).
pub struct Oracle {
    // Dropped in this order: the connection before its runtime, both before the guard.
    conn: Connection,
    rt: Runtime,
    _held: MutexGuard<'static, ()>,
}

impl Oracle {
    /// Connects to `ORACLE_URL` as user `probe` (panics if that fails, without the URL), once no
    /// other Oracle executor of this process lives.
    pub fn connect() -> Oracle {
        let held = ORACLE.lock().unwrap_or_else(|p| p.into_inner());
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a tokio runtime");
        let url = std::env::var("ORACLE_URL").expect("ORACLE_URL must be set");
        let config = oracle_config(&url).unwrap_or_else(|| {
            panic!("Oracle: ORACLE_URL is not oracle://<user>:<password>@<host>:<port>/<service>")
        });
        let conn = rt
            .block_on(Connection::connect_with_config(config))
            .unwrap_or_else(|e| panic!("Oracle: connect to ORACLE_URL: {}", oracle_error(&e)));
        let user = rt
            .block_on(conn.query("SELECT USER FROM DUAL", &[]))
            .unwrap_or_else(|e| panic!("Oracle: USER: {}", oracle_error(&e)));
        let user = user.rows.first().and_then(|r| r.values().first().cloned());
        assert!(
            matches!(&user, Some(Value::String(u)) if u == SCHEMA),
            "Oracle: ORACLE_URL must connect as user probe (its own schema holds the seed)"
        );
        Oracle {
            conn,
            rt,
            _held: held,
        }
    }

    /// Runs `sql` (its markers as [`markers`] writes them), binding `values`, every row fetched.
    fn run(&self, sql: &str, values: &[Value]) -> Result<Rows, String> {
        self.rt.block_on(async {
            let mut result = self
                .conn
                .query(sql, values)
                .await
                .map_err(|e| oracle_error(&e))?;
            let columns = std::mem::take(&mut result.columns);
            let mut rows = std::mem::take(&mut result.rows);
            while result.has_more_rows {
                result = self
                    .conn
                    .fetch_more(result.cursor_id, &columns, FETCH)
                    .await
                    .map_err(|e| oracle_error(&e))?;
                rows.append(&mut result.rows);
            }
            Ok(Rows {
                columns: columns
                    .iter()
                    .map(|c| (c.name.clone(), format!("{:?}", c.oracle_type)))
                    .collect(),
                rows: rows
                    .iter()
                    .map(|r| r.values().iter().map(oracle_cell).collect())
                    .collect(),
            })
        })
    }

    /// Runs a statement without rows (no parameters).
    fn execute(&self, sql: &str) -> Result<(), String> {
        self.rt
            .block_on(self.conn.execute(sql, &[]))
            .map(|_| ())
            .map_err(|e| oracle_error(&e))
    }
}

impl Executor for Oracle {
    fn engine(&self) -> Engine {
        Engine::Oracle
    }

    fn seed(&mut self, statements: &[String]) -> Result<(), String> {
        // The seed's tables that exist are dropped first (the user's other tables are kept).
        let existing = self
            .run("SELECT TABLE_NAME FROM USER_TABLES", &[])
            .map_err(|e| format!("Oracle seed: USER_TABLES: {e}"))?;
        let existing: Vec<String> = existing
            .rows
            .iter()
            .filter_map(|r| match r.first() {
                Some(Cell::Text(t)) => Some(t.clone()),
                _ => None,
            })
            .collect();
        for table in statements.iter().filter_map(|s| created_table(s)) {
            if existing.contains(&table) {
                self.execute(&format!(
                    "DROP TABLE \"{}\" PURGE",
                    table.replace('"', "\"\"")
                ))
                .map_err(|e| format!("Oracle seed: drop {table}: {e}"))?;
            }
        }
        for s in statements {
            self.execute(s)
                .map_err(|e| format!("Oracle seed: {e}\n{s}"))?;
        }
        self.rt
            .block_on(self.conn.commit())
            .map_err(|e| format!("Oracle seed: commit: {}", oracle_error(&e)))
    }

    fn names(&self, schema: &str, table: &str) -> Vec<String> {
        vec![spelled(schema), spelled(table)]
    }

    fn catalog(&self, schema: &str) -> Vec<Table> {
        let sql = "SELECT TABLE_NAME, COLUMN_NAME, DATA_TYPE, DATA_PRECISION, DATA_SCALE, \
                   CHAR_LENGTH FROM ALL_TAB_COLUMNS WHERE OWNER = :1 \
                   ORDER BY TABLE_NAME, COLUMN_ID";
        let found = self
            .run(sql, &[Value::String(schema.to_string())])
            .unwrap_or_else(|e| panic!("ALL_TAB_COLUMNS: {e}"));
        let mut tables: Vec<Table> = Vec::new();
        for row in &found.rows {
            let text = |i: usize| match row.get(i) {
                Some(Cell::Text(s)) => s.clone(),
                _ => String::new(),
            };
            let number = |i: usize| match row.get(i) {
                Some(Cell::Exact(n)) => n.parse::<i64>().ok(),
                _ => None,
            };
            // `CHAR_LENGTH` is 0 for a type without one.
            let chars = number(5).filter(|n| *n > 0);
            let (table, name) = (text(0), text(1));
            let target_type = catalog_type(&text(2), number(3), number(4), chars);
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
        let (sql, order) = markers(sql, binds.len())?;
        let values: Vec<Value> = order
            .iter()
            .map(|&i| oracle_value(&binds[i]))
            .collect::<Result<_, _>>()?;
        self.run(&sql, &values).map_err(|e| withheld(e, binds))
    }

    fn source_view(&mut self, topology: Topology, _target: &dyn Executor) -> Result<(), String> {
        match topology {
            Topology::Native => Ok(()),
            Topology::TrexHanaScan => Err("Oracle is not a source under trex's topology".into()),
        }
    }
}
