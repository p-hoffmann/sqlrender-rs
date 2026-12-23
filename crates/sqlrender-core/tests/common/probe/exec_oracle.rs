//! The Oracle executor: the database of `ORACLE_URL` (`oracle://<user>:<password>@<host>:<port>/
//! <service>`, never printed: it holds the password), connected as user `PROBE`, whose own
//! schema holds the seed (an Oracle schema is a user: `gvenzl/oracle-free` with
//! `APP_USER=probe`). Parameters are bound as `:1`, `:2`, … in the order they appear
//! ([`markers`]).
//!
//! A result's column types are oracle-rs's [`OracleType`](oracle_rs::OracleType) names
//! (`Number`, `Varchar`, `Date`, …); a catalog's are composed from `ALL_TAB_COLUMNS`
//! (`NUMBER(9,0)`, `NUMBER`, `VARCHAR2(50)`, `BINARY_DOUBLE`, `DATE`, `TIMESTAMP(6)`), the
//! spelling `ORACLE`'s `column_type` reads. Values are read by their column's type
//! ([`oracle_cell`]): a `NUMBER` with its digits, a `BINARY_DOUBLE` bit for bit (fetched as
//! `RAW`, [`exact_floats`]), a `DATE` as the timestamp it is (Oracle's `DATE` holds a time of
//! day), a `TIMESTAMP` to the microsecond. No statement cache: the seed drops and re-creates
//! tables a cached cursor would still name. A session is replaced after a failed statement
//! (Oracle Free ends it) and after [`CURSORS`] statements (oracle-rs closes no cursor).
//!
//! The seed (`seed/oracle.sql`) holds hana.sql's rows in Oracle's types; Oracle stores the empty
//! text `''` as `NULL`, so its rows holding `''` hold `NULL`. The table `types` is
//! left out (`pairs.toml` `[skip_tables] oracle`): its SMALLINT, REAL, TIME and VARCHAR(n)
//! columns sit beside HANA's own types, and the facts leave them unverified here. Only the tables the seed creates are dropped
//! before it runs.

use super::cells::{float, withheld, Cell};
use super::format::{ParamType, Topology};
use super::{Bound, Column, Executor, Rows, Table};
use oracle_rs::{BindParam, ColumnInfo, Config, Connection, OracleType, Row, Value};
use sqlrender_core::engine::Engine;
use std::cell::Cell as CountCell;
use std::sync::{Mutex, MutexGuard};
use tokio::runtime::Runtime;

/// The schema the seed is in: the user's own (`ORACLE_URL`'s user must be `probe`).
pub const SCHEMA: &str = "PROBE";

/// Held by the one live Oracle executor of the test process: the probes' schema is shared.
static ORACLE: Mutex<()> = Mutex::new(());

/// The rows fetched per round trip after the first.
const FETCH: u32 = 100;

/// The statements a session runs before it is replaced. oracle-rs never closes a cursor (it
/// sends no close-cursors message), so each statement keeps one open on the server, and
/// Oracle ends a statement past `OPEN_CURSORS` (300 by default) with ORA-01000, which this
/// client reads as a closed connection.
const CURSORS: u32 = 200;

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

/// `SQLERRM`'s text (`ORA-00904: "X": invalid identifier`) as `[ORA-00904] "X": invalid
/// identifier`, the form [`oracle_error`] gives; `None` for another text.
pub fn ora_message(m: &str) -> Option<String> {
    let rest = m.trim_end().strip_prefix("ORA-")?;
    let (code, text) = rest.split_once(':')?;
    (code.len() == 5 && code.bytes().all(|b| b.is_ascii_digit()))
        .then(|| format!("[ORA-{code}] {}", text.trim_start()))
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

/// An Oracle value of a column of type `ty` as oracle-rs decodes it, in its natural [`Cell`]
/// form. oracle-rs's query path gives a `NUMBER` as its decimal text ([`Value::String`]), which
/// is a [`Cell::Exact`] here; a `BINARY_DOUBLE` or `BINARY_FLOAT` as the bytes of its IEEE bits
/// ([`Value::Bytes`], the form [`exact_floats`] selects; its text form is lossy), which is a
/// [`Cell::Approx`]; a `BOOLEAN` (23ai) as the text of its bytes, the last 1 for true. A `DATE`
/// is a [`Cell::Timestamp`] (it holds a time of day; one at midnight equals a date). A value not
/// modelled here (a time zone's timestamp, a LOB, binary, …) is [`Cell::Other`] naming its kind
/// only.
pub fn oracle_cell(v: &Value, ty: OracleType) -> Cell {
    let other = |name: &str| Cell::Other(format!("oracle {name}"));
    match (ty, v) {
        (_, Value::Null) => Cell::Null,
        (OracleType::Number, Value::String(n)) => {
            let digits = n.strip_prefix('-').unwrap_or(n);
            let numeric = !digits.is_empty()
                && digits.chars().all(|c| c.is_ascii_digit() || c == '.')
                && digits.chars().filter(|c| *c == '.').count() <= 1;
            if numeric {
                Cell::Exact(n.clone())
            } else {
                other("NUMBER")
            }
        }
        (OracleType::BinaryDouble, Value::Bytes(b)) => match <[u8; 8]>::try_from(b.as_slice()) {
            Ok(bits) => Cell::Approx(float(f64::from_be_bytes(bits), false)),
            Err(_) => other("BINARY_DOUBLE"),
        },
        (OracleType::BinaryFloat, Value::Bytes(b)) => match <[u8; 4]>::try_from(b.as_slice()) {
            Ok(bits) => Cell::Approx(float(f64::from(f32::from_be_bytes(bits)), false)),
            Err(_) => other("BINARY_FLOAT"),
        },
        (OracleType::BinaryDouble, _) => other("BINARY_DOUBLE"),
        (OracleType::BinaryFloat, _) => other("BINARY_FLOAT"),
        (OracleType::Boolean, Value::String(t)) if !t.is_empty() && t.is_ascii() => {
            Cell::Bool(t.as_bytes().last() == Some(&1))
        }
        (OracleType::Boolean, _) => other("BOOLEAN"),
        (OracleType::Varchar | OracleType::Char | OracleType::Long, Value::String(s)) => {
            Cell::Text(s.clone())
        }
        (_, Value::Integer(i)) => Cell::Exact(i.to_string()),
        (_, Value::Number(n)) if n.is_max_negative => other("NUMBER -1e126"),
        (_, Value::Number(n)) => Cell::Exact(n.value.clone()),
        (_, Value::Float(x)) => Cell::Approx(float(*x, false)),
        (_, Value::Boolean(b)) => Cell::Bool(*b),
        (_, Value::Date(d)) => {
            match timestamp_text((d.year, d.month, d.day, d.hour, d.minute, d.second, 0)) {
                Some(ts) => Cell::Timestamp(ts),
                None => other("DATE"),
            }
        }
        (_, Value::Timestamp(t)) if t.tz_hour_offset != 0 || t.tz_minute_offset != 0 => {
            other("TIMESTAMP WITH TIME ZONE")
        }
        (_, Value::Timestamp(t)) => {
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
        (_, Value::Bytes(_)) => other("RAW"),
        (_, Value::Lob(_)) => other("LOB"),
        _ => other("value"),
    }
}

/// `sql` (a query whose result columns are of `types`) selecting each `BINARY_DOUBLE` and
/// `BINARY_FLOAT` column as the `RAW` of its IEEE bits (`UTL_RAW.CAST_FROM_BINARY_DOUBLE`,
/// big-endian), every other column as it is, in the rows' order; `None` without such a column.
/// oracle-rs decodes those types as lossy text on its query path, so their bits are fetched
/// this way. The query is a factored subquery whose columns are renamed `C1`, `C2`, … (its own
/// names may repeat); `ROWNUM` over it numbers the rows in its order, which the outer query
/// keeps.
pub fn exact_floats(sql: &str, types: &[OracleType]) -> Option<String> {
    if !types
        .iter()
        .any(|t| matches!(t, OracleType::BinaryDouble | OracleType::BinaryFloat))
    {
        return None;
    }
    let names: Vec<String> = (1..=types.len()).map(|i| format!("C{i}")).collect();
    let items: Vec<String> = types
        .iter()
        .zip(&names)
        .map(|(t, c)| match t {
            OracleType::BinaryDouble => format!("UTL_RAW.CAST_FROM_BINARY_DOUBLE({c})"),
            OracleType::BinaryFloat => format!("UTL_RAW.CAST_FROM_BINARY_FLOAT({c})"),
            _ => c.clone(),
        })
        .collect();
    Some(format!(
        "WITH Q_ ({}) AS ({sql}) SELECT {} FROM (SELECT ROWNUM AS RN_, Q_.* FROM Q_) ORDER BY RN_",
        names.join(", "),
        items.join(", ")
    ))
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
    /// The statements run on `conn` (each holds a cursor; see [`CURSORS`]).
    opened: CountCell<u32>,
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
        let conn = Self::open(&rt);
        Oracle {
            conn,
            opened: CountCell::new(0),
            rt,
            _held: held,
        }
    }

    /// A new connection to `ORACLE_URL`, checked to be user `probe`'s.
    fn open(rt: &Runtime) -> Connection {
        let url = std::env::var("ORACLE_URL").expect("ORACLE_URL must be set");
        let config = oracle_config(&url).unwrap_or_else(|| {
            panic!("Oracle: ORACLE_URL is not oracle://<user>:<password>@<host>:<port>/<service>")
        });
        let conn = rt
            .block_on(Connection::connect_with_config(
                // No statement cache: a cached cursor outlives the seed's drop of its table.
                config.with_statement_cache_size(0),
            ))
            .unwrap_or_else(|e| panic!("Oracle: connect to ORACLE_URL: {}", oracle_error(&e)));
        let user = rt
            .block_on(conn.query("SELECT USER FROM DUAL", &[]))
            .unwrap_or_else(|e| panic!("Oracle: USER: {}", oracle_error(&e)));
        let user = user.rows.first().and_then(|r| r.values().first().cloned());
        assert!(
            matches!(&user, Some(Value::String(u)) if u == SCHEMA),
            "Oracle: ORACLE_URL must connect as user probe (its own schema holds the seed)"
        );
        conn
    }

    /// Replaces the connection by a new one. Oracle Free ends the session when a statement
    /// fails (oracle-rs then reads no error), so every later statement would fail too.
    fn reconnect(&mut self) {
        let _ = self.rt.block_on(self.conn.close());
        self.conn = Self::open(&self.rt);
        self.opened.set(0);
    }

    /// Counts a statement about to run on the connection (its cursor stays open).
    fn opens(&self) {
        self.opened.set(self.opened.get() + 1);
    }

    /// Whether the connection has run its [`CURSORS`] statements.
    fn spent(&self) -> bool {
        self.opened.get() >= CURSORS
    }

    /// Why the query `sql` failed where its error came without details (the connection
    /// closed): the error `DBMS_SQL.PARSE` gives it, on a new connection, as
    /// `[ORA-nnnnn] message`; else `error` as it is. Parsing binds no value, so the message
    /// holds none.
    fn diagnosed(&mut self, sql: &str, error: String) -> String {
        let query = {
            let head = sql.trim_start().get(..6).unwrap_or("");
            head.eq_ignore_ascii_case("SELECT")
                || head
                    .get(..4)
                    .is_some_and(|h| h.eq_ignore_ascii_case("WITH"))
        };
        if !query || !error.contains("closed") {
            return error;
        }
        let block = "DECLARE c INTEGER := DBMS_SQL.OPEN_CURSOR; BEGIN \
                     DBMS_SQL.PARSE(c, :1, DBMS_SQL.NATIVE); DBMS_SQL.CLOSE_CURSOR(c); \
                     :2 := NULL; EXCEPTION WHEN OTHERS THEN DBMS_SQL.CLOSE_CURSOR(c); \
                     :2 := SQLERRM; END;";
        let params = [
            BindParam::input(Value::String(sql.to_string())),
            BindParam::output(OracleType::Varchar, 4000),
        ];
        self.opens();
        let found = self.rt.block_on(self.conn.execute_plsql(block, &params));
        let message = match found {
            Ok(r) => r.out_values.iter().find_map(|v| match v {
                Value::String(m) if m.starts_with("ORA-") => Some(m.clone()),
                _ => None,
            }),
            Err(_) => {
                self.reconnect();
                None
            }
        };
        match message.as_deref().and_then(ora_message) {
            Some(m) => m,
            None => format!("{error} (it parses: a run-time error)"),
        }
    }

    /// Runs `sql` (its markers as [`markers`] writes them), binding `values`, every row fetched.
    /// A result with a `BINARY_DOUBLE` or `BINARY_FLOAT` column is fetched again through
    /// [`exact_floats`], for its bits.
    fn run(&self, sql: &str, values: &[Value]) -> Result<Rows, String> {
        let (columns, rows) = self.fetch(sql, values)?;
        let types: Vec<OracleType> = columns.iter().map(|c| c.oracle_type).collect();
        let rows = match exact_floats(sql, &types) {
            Some(exact) if !rows.is_empty() => self.fetch(&exact, values)?.1,
            _ => rows,
        };
        Ok(Rows {
            columns: columns
                .iter()
                .map(|c| (c.name.clone(), format!("{:?}", c.oracle_type)))
                .collect(),
            rows: rows
                .iter()
                .map(|r| {
                    r.values()
                        .iter()
                        .zip(&types)
                        .map(|(v, t)| oracle_cell(v, *t))
                        .collect()
                })
                .collect(),
        })
    }

    /// The result columns and every row of `sql`.
    fn fetch(&self, sql: &str, values: &[Value]) -> Result<(Vec<ColumnInfo>, Vec<Row>), String> {
        self.opens();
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
            Ok((columns, rows))
        })
    }

    /// Runs a statement without rows (no parameters).
    fn execute(&self, sql: &str) -> Result<(), String> {
        self.opens();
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
        // A new session for each seed: an earlier pair's failed statement may have ended this one.
        self.reconnect();
        // The seed's tables that exist are dropped first (the user's other tables are kept), in
        // one block on the server: no client-side list of tables to go stale.
        let tables: Vec<String> = statements.iter().filter_map(|s| created_table(s)).collect();
        if !tables.is_empty() {
            let names: Vec<String> = tables
                .iter()
                .map(|t| format!("'{}'", t.replace('\'', "''")))
                .collect();
            let drop = format!(
                "BEGIN FOR t IN (SELECT TABLE_NAME FROM USER_TABLES WHERE TABLE_NAME IN ({})) \
                 LOOP EXECUTE IMMEDIATE 'DROP TABLE \"' || t.TABLE_NAME || '\" PURGE'; \
                 END LOOP; END;",
                names.join(", ")
            );
            self.opens();
            self.rt
                .block_on(self.conn.execute_plsql(&drop, &[]))
                .map_err(|e| format!("Oracle seed: drop its tables: {}", oracle_error(&e)))?;
        }
        for s in statements {
            if self.spent() {
                // What the seed wrote so far is kept: committed before the new session.
                self.rt
                    .block_on(self.conn.commit())
                    .map_err(|e| format!("Oracle seed: commit: {}", oracle_error(&e)))?;
                self.reconnect();
            }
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
        if self.spent() {
            self.reconnect();
        }
        let (sql, order) = markers(sql, binds.len())?;
        let values: Vec<Value> = order
            .iter()
            .map(|&i| oracle_value(&binds[i]))
            .collect::<Result<_, _>>()?;
        match self.run(&sql, &values) {
            Ok(rows) => Ok(rows),
            Err(e) => {
                // A failed statement ends the session: the next probe gets a new one.
                self.reconnect();
                let e = self.diagnosed(&sql, e);
                Err(withheld(e, binds))
            }
        }
    }

    fn source_view(&mut self, topology: Topology, _target: &dyn Executor) -> Result<(), String> {
        match topology {
            Topology::Native => Ok(()),
            Topology::TrexHanaScan => Err("Oracle is not a source under trex's topology".into()),
        }
    }
}
