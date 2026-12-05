//! Runs the `fixtures/exec` scripts, translated for `oracle`, on a real Oracle database.
//!
//! The tests are ignored unless asked for (`--include-ignored`) and need `ORACLE_URL`, written
//! `oracle://<user>:<password>@<host>:<port>/<service>`, e.g.
//! `oracle://sqlrender:…@localhost:1521/FREEPDB1` for `gvenzl/oracle-free` with
//! `APP_USER=sqlrender`. The client (`oracle-rs`) speaks Oracle's network protocol in Rust, so
//! no Oracle Client libraries are needed.
//!
//! **Temp tables.** Oracle's are emulated: each script is translated with the user's own schema
//! as the temp emulation schema and a session ID of its own, so scripts running side by side
//! cannot see each other's tables; the emulated tables (`<session id>…`) are dropped afterwards.
//!
//! **Dates.** The corpus writes date values as `'YYYY-MM-DD'` strings, which Oracle converts by
//! the session's `NLS_DATE_FORMAT` (SQL Server reads that form whatever its settings); the
//! session sets it to `YYYY-MM-DD`, as an OHDSI Oracle connection would. Date-time values are
//! written `'YYYY-MM-DD hh:mm:ss[.fff]'` and read by `NLS_TIMESTAMP_FORMAT`, which the session
//! sets to `YYYY-MM-DD HH24:MI:SS.FF` (the fraction may be left out). Result columns holding
//! dates are declared per script (`common::exec::date_columns`): a cell of a declared column must
//! be a `DATE` or `TIMESTAMP` and is compared as `YYYY-MM-DD[ hh:mm:ss]`; a date cell in an
//! undeclared column, or a non-date cell in a declared one, is shown marked and fails.
//!
//! `datediff_month_boundary` stays ignored: SqlRender writes `DATEDIFF(month, …)` as
//! `MONTHS_BETWEEN`, not SQL Server's month-boundary count (the same parity gap as PostgreSQL's).
//! `dateadd_month_end` stays ignored too: SqlRender writes `DATEADD(month, …)` as `ADD_MONTHS`,
//! which maps a month's last day to the next month's last day (2019-11-30 -> 2019-12-31) where
//! SQL Server keeps the day (2019-12-30).

mod common;
use common::exec::{assert_result, date_columns, load_script, prepare_statements};
use oracle_rs::{Config, Connection, Value};
use sqlrender_core::{generate_session_id, TargetDialect, TranslateOptions};

/// `ORACLE_URL` as host, port, service, user and password.
fn config() -> Config {
    let url = std::env::var("ORACLE_URL")
        .expect("ORACLE_URL must be set (oracle://user:password@host:port/service)");
    parse_url(&url).unwrap_or_else(|| {
        panic!("ORACLE_URL is not oracle://user:password@host:port/service: {url}")
    })
}

fn parse_url(url: &str) -> Option<Config> {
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

/// A date cell as `YYYY-MM-DD[ hh:mm:ss]`; `None` for a cell that is not a date.
fn date_text(v: &Value) -> Option<String> {
    let (y, mo, d, h, mi, s) = match v {
        Value::Date(d) => (d.year, d.month, d.day, d.hour, d.minute, d.second),
        Value::Timestamp(t) => (t.year, t.month, t.day, t.hour, t.minute, t.second),
        _ => return None,
    };
    Some(if (h, mi, s) == (0, 0, 0) {
        format!("{y:04}-{mo:02}-{d:02}")
    } else {
        format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
    })
}

/// Any other cell as text; `None` for NULL.
fn text(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Integer(i) => Some(i.to_string()),
        Value::Float(f) => Some(f.to_string()),
        Value::Number(n) => Some(n.as_str().to_string()),
        Value::Boolean(b) => Some(u8::from(*b).to_string()),
        other => panic!("unexpected cell {other:?}"),
    }
}

/// One result cell: a date in a declared date column, anything else elsewhere (see the module
/// docs). A cell of the wrong kind comes back marked, so it cannot equal an expected value.
fn cell(v: &Value, is_date: bool) -> Option<String> {
    if v.is_null() {
        return None;
    }
    match (date_text(v), is_date) {
        (Some(date), true) => Some(date),
        (None, false) => text(v),
        (Some(date), false) => Some(format!("<date in a non-date column: {date}>")),
        (None, true) => Some(format!("<not a date: {v:?}>")),
    }
}

async fn exec(name: &str) {
    let config = config();
    let schema = config.username.clone();
    let session = generate_session_id();
    let opts = TranslateOptions::new()
        .with_temp_emulation_schema(schema.clone())
        .with_session_id(session.clone());
    let script = load_script(name);
    let stmts = prepare_statements(&script, TargetDialect::Oracle, &schema, &opts);
    let conn = Connection::connect_with_config(config)
        .await
        .expect("connect to ORACLE_URL");
    set_nls(&conn, "NLS_DATE_FORMAT", "YYYY-MM-DD").await;
    set_nls(&conn, "NLS_TIMESTAMP_FORMAT", "YYYY-MM-DD HH24:MI:SS.FF").await;
    let dates = date_columns(name);
    let mut actual: Vec<Vec<Option<String>>> = Vec::new();
    for s in &stmts {
        let is_query = {
            let head = s.trim_start().to_ascii_uppercase();
            head.starts_with("SELECT") || head.starts_with("WITH")
        };
        if !is_query {
            conn.execute(s, &[])
                .await
                .unwrap_or_else(|e| panic!("{name} on oracle: {e}\nstatement: {s}"));
            continue;
        }
        let mut result = conn
            .query(s, &[])
            .await
            .unwrap_or_else(|e| panic!("{name} on oracle: {e}\nstatement: {s}"));
        let columns = std::mem::take(&mut result.columns);
        let mut rows = std::mem::take(&mut result.rows);
        while result.has_more_rows {
            result = conn
                .fetch_more(result.cursor_id, &columns, 100)
                .await
                .unwrap_or_else(|e| panic!("{name} on oracle: fetch: {e}\nstatement: {s}"));
            rows.append(&mut result.rows);
        }
        let header: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
        for d in dates {
            assert!(
                header.iter().any(|h| h.eq_ignore_ascii_case(d)),
                "{name}: no result column {d}"
            );
        }
        let is_date: Vec<bool> = header
            .iter()
            .map(|h| dates.iter().any(|d| h.eq_ignore_ascii_case(d)))
            .collect();
        actual = vec![header.into_iter().map(Some).collect()];
        for row in &rows {
            actual.push(
                row.values()
                    .iter()
                    .zip(&is_date)
                    .map(|(v, is_date)| cell(v, *is_date))
                    .collect(),
            );
        }
    }
    conn.commit().await.expect("commit");
    drop_emulated_tables(&conn, &session).await;
    conn.close().await.expect("close");
    assert_result(&script, "oracle", actual);
}

/// `ALTER SESSION SET <parameter> = '<value>'`, checked in `nls_session_parameters`.
/// oracle-rs 0.1.7 cannot decode the server's answer to an NLS change ("invalid length
/// indicator"); the change is made and the connection stays usable, so that one error is
/// tolerated and the setting read back instead.
async fn set_nls(conn: &Connection, parameter: &str, value: &str) {
    let sql = format!("ALTER SESSION SET {parameter} = '{value}'");
    if let Err(e) = conn.execute(&sql, &[]).await {
        assert!(
            e.to_string().contains("invalid length indicator"),
            "{sql}: {e}"
        );
    }
    let check = format!("SELECT value FROM nls_session_parameters WHERE parameter = '{parameter}'");
    let got = conn
        .query(&check, &[])
        .await
        .unwrap_or_else(|e| panic!("{check}: {e}"));
    let got = got.rows.first().and_then(|r| r.values().first().cloned());
    assert!(
        matches!(&got, Some(Value::String(v)) if v == value),
        "{parameter} is {got:?} after `{sql}`"
    );
}

/// Drops this script's emulated temp tables (`<session id>…`).
async fn drop_emulated_tables(conn: &Connection, session: &str) {
    let tables = conn
        .query(
            &format!(
                "SELECT table_name FROM user_tables WHERE table_name LIKE '{}%'",
                session.to_ascii_uppercase()
            ),
            &[],
        )
        .await
        .expect("list emulated temp tables");
    for row in &tables.rows {
        if let Some(Value::String(t)) = row.values().first() {
            conn.execute(&format!("DROP TABLE {t} PURGE"), &[])
                .await
                .unwrap_or_else(|e| panic!("drop {t}: {e}"));
        }
    }
}

fn run(name: &str) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(exec(name));
}

macro_rules! exec_tests {
    ($($name:ident),*) => {$(
        #[test]
        #[ignore = "needs ORACLE_URL; run with --include-ignored"]
        fn $name() { run(stringify!($name)); }
    )*};
}

exec_tests!(
    obs_periods,
    concept_labels,
    visit_windows,
    drug_totals,
    datediff_time_units
);

#[test]
#[ignore = "DATEDIFF(month): MONTHS_BETWEEN (SqlRender parity) vs SQL Server boundary counting"]
fn datediff_month_boundary() {
    run("datediff_month_boundary");
}

#[test]
#[ignore = "DATEADD(month): ADD_MONTHS maps month-end to month-end (SqlRender parity)"]
fn dateadd_month_end() {
    run("dateadd_month_end");
}

/// The URL parsing and cell conversions, without a server.
#[test]
fn offline() {
    let c = parse_url("oracle://app:secret@db.example:1521/FREEPDB1").unwrap();
    assert_eq!(c.username, "app");
    assert!(parse_url("postgres://a:b@c:1/d").is_none());
    assert!(parse_url("oracle://a@c:1/d").is_none());
    let date = Value::Date(oracle_rs::types::OracleDate {
        year: 2020,
        month: 2,
        day: 14,
        hour: 0,
        minute: 0,
        second: 0,
    });
    assert_eq!(cell(&date, true).as_deref(), Some("2020-02-14"));
    assert_ne!(cell(&date, false).as_deref(), Some("2020-02-14"));
    let text_date = Value::String("2020-02-14".into());
    assert_ne!(cell(&text_date, true).as_deref(), Some("2020-02-14"));
    assert_eq!(cell(&Value::Integer(7), false).as_deref(), Some("7"));
    assert_eq!(cell(&Value::Null, true), None);
}
