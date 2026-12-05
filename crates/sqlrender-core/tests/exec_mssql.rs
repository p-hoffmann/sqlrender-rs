//! Runs the `fixtures/exec` scripts, translated for `sql server`, on a real SQL Server.
//!
//! The tests are ignored unless asked for (`--include-ignored`) and need `MSSQL_URL`, an
//! ADO.NET connection string such as
//! `server=tcp:localhost,1433;user=sa;password=…;TrustServerCertificate=true`. The client
//! (`tiberius`) is built without TLS, so the server must allow unencrypted connections (the
//! default for `mcr.microsoft.com/mssql/server`). Every script runs in a fresh database, so
//! one run cannot see another's tables, and the database is dropped afterwards.
//!
//! **Dates.** SQL Server returns `DATE`, `DATETIME` and `DATETIME2` cells as their own types.
//! Result columns holding dates are declared per script (`common::exec::date_columns`): a cell
//! of a declared column must be one of those types and is compared as `YYYY-MM-DD[ hh:mm:ss]`;
//! a date cell in an undeclared column, or a non-date cell in a declared one, is shown marked
//! and fails the comparison.
//!
//! `datediff_month_boundary` runs here: `DATEDIFF` is SQL Server's own, so its expected values
//! (SQL Server's month-boundary counting) hold.

mod common;
use common::exec::{assert_result, date_columns, date_from_unix, load_script, prepare};
use sqlrender_core::TargetDialect;
use tiberius::{Client, ColumnData, Config};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

type Conn = Client<Compat<TcpStream>>;

/// Days from 0001-01-01 (SQL Server's `DATE` epoch) to 1970-01-01.
const DATE_EPOCH: i64 = 719_162;

/// Days from 1900-01-01 (SQL Server's `DATETIME` epoch) to 1970-01-01.
const DATETIME_EPOCH: i64 = 25_567;

async fn connect(database: Option<&str>) -> Conn {
    let url = std::env::var("MSSQL_URL").expect(
        "MSSQL_URL must be set (server=tcp:host,port;user=…;password=…;TrustServerCertificate=true)",
    );
    let mut config = Config::from_ado_string(&url).expect("parse MSSQL_URL");
    if let Some(db) = database {
        config.database(db);
    }
    let tcp = TcpStream::connect(config.get_addr())
        .await
        .expect("connect to MSSQL_URL");
    tcp.set_nodelay(true).unwrap();
    Client::connect(config, tcp.compat_write())
        .await
        .expect("log in to MSSQL_URL")
}

/// A date cell as `YYYY-MM-DD[ hh:mm:ss]`; `None` for a cell that is not a date.
fn date_text(v: &ColumnData<'_>) -> Option<Option<String>> {
    let secs = match v {
        ColumnData::Date(d) => d.map(|d| (i64::from(d.days()) - DATE_EPOCH) * 86_400),
        ColumnData::DateTime(d) => d.map(|d| {
            (i64::from(d.days()) - DATETIME_EPOCH) * 86_400 + i64::from(d.seconds_fragments()) / 300
        }),
        ColumnData::DateTime2(d) => d.map(|d| {
            let t = d.time();
            (i64::from(d.date().days()) - DATE_EPOCH) * 86_400
                + (t.increments() / 10u64.pow(u32::from(t.scale()))) as i64
        }),
        _ => return None,
    };
    Some(secs.map(date_from_unix))
}

/// Any other cell as text.
fn text(v: &ColumnData<'_>) -> Option<String> {
    match v {
        ColumnData::U8(x) => x.map(|x| x.to_string()),
        ColumnData::I16(x) => x.map(|x| x.to_string()),
        ColumnData::I32(x) => x.map(|x| x.to_string()),
        ColumnData::I64(x) => x.map(|x| x.to_string()),
        ColumnData::F32(x) => x.map(|x| x.to_string()),
        ColumnData::F64(x) => x.map(|x| x.to_string()),
        ColumnData::Bit(x) => x.map(|x| u8::from(x).to_string()),
        ColumnData::String(x) => x.as_ref().map(|x| x.to_string()),
        ColumnData::Numeric(x) => x.map(|x| x.to_string()),
        ColumnData::Guid(x) => x.map(|x| x.to_string()),
        other => panic!("unexpected cell type {other:?}"),
    }
}

/// One result cell: a date in a declared date column, anything else elsewhere (see the module
/// docs). A cell of the wrong kind comes back marked, so it cannot equal an expected value.
fn cell(v: &ColumnData<'_>, is_date: bool) -> Option<String> {
    match (date_text(v), is_date) {
        (Some(date), true) => date,
        (None, false) => text(v),
        (Some(date), false) => Some(format!("<date in a non-date column: {date:?}>")),
        (None, true) => Some(format!("<not a date: {v:?}>")),
    }
}

/// Runs `sql`, discarding any rows.
async fn run_batch(client: &mut Conn, sql: &str) {
    client
        .simple_query(sql)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
        .into_results()
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

async fn exec(name: &str) {
    let script = load_script(name);
    let stmts = prepare(&script, TargetDialect::SqlServer, "dbo");
    let db = format!("sqlrender_exec_{name}");
    let mut admin = connect(None).await;
    let fresh = format!("DROP DATABASE IF EXISTS {db}; CREATE DATABASE {db}");
    run_batch(&mut admin, &fresh).await;
    let mut client = connect(Some(&db)).await;
    let dates = date_columns(name);
    let mut actual: Vec<Vec<Option<String>>> = Vec::new();
    for s in &stmts {
        let results = client
            .simple_query(s.as_str())
            .await
            .unwrap_or_else(|e| panic!("{name} on sql server: {e}\nstatement: {s}"))
            .into_results()
            .await
            .unwrap_or_else(|e| panic!("{name} on sql server: {e}\nstatement: {s}"));
        // Keep the rows of the last statement that returned any.
        let Some(rows) = results.into_iter().rev().find(|r| !r.is_empty()) else {
            continue;
        };
        let header: Vec<String> = rows[0]
            .columns()
            .iter()
            .map(|c| c.name().to_string())
            .collect();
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
                row.cells()
                    .zip(&is_date)
                    .map(|((_, v), is_date)| cell(v, *is_date))
                    .collect(),
            );
        }
    }
    drop(client);
    run_batch(&mut admin, &format!("DROP DATABASE IF EXISTS {db}")).await;
    assert_result(&script, "sql server", actual);
}

fn run(name: &str) {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()
        .unwrap()
        .block_on(exec(name));
}

macro_rules! exec_tests {
    ($($name:ident),*) => {$(
        #[test]
        #[ignore = "needs MSSQL_URL; run with --include-ignored"]
        fn $name() { run(stringify!($name)); }
    )*};
}

// `datediff_month_boundary` included: SQL Server's own DATEDIFF counts month boundaries.
exec_tests!(
    obs_periods,
    concept_labels,
    visit_windows,
    drug_totals,
    dateadd_month_end,
    datediff_month_boundary,
    datediff_time_units
);

/// The cell conversions, without a server.
#[test]
fn cells() {
    use tiberius::time::{Date, DateTime, DateTime2, Time};
    // 2020-02-14: 737_468 days after 0001-01-01, 43_873 days after 1900-01-01.
    let date = ColumnData::Date(Some(Date::new(737_468)));
    assert_eq!(cell(&date, true).as_deref(), Some("2020-02-14"));
    let dt = ColumnData::DateTime(Some(DateTime::new(43_873, 0)));
    assert_eq!(cell(&dt, true).as_deref(), Some("2020-02-14"));
    let noon = ColumnData::DateTime(Some(DateTime::new(43_873, 12 * 3600 * 300)));
    assert_eq!(cell(&noon, true).as_deref(), Some("2020-02-14 12:00:00"));
    let dt2 = ColumnData::DateTime2(Some(DateTime2::new(
        Date::new(737_468),
        Time::new(90 * 10_000_000, 7),
    )));
    assert_eq!(cell(&dt2, true).as_deref(), Some("2020-02-14 00:01:30"));
    assert_eq!(cell(&ColumnData::Date(None), true), None);
    // The wrong kind of cell for its column is marked.
    let text = ColumnData::String(Some("2020-02-14".into()));
    assert_ne!(cell(&text, true).as_deref(), Some("2020-02-14"));
    assert_ne!(cell(&date, false).as_deref(), Some("2020-02-14"));
    assert_eq!(cell(&ColumnData::I32(Some(7)), false).as_deref(), Some("7"));
    assert_eq!(
        cell(&ColumnData::Bit(Some(true)), false).as_deref(),
        Some("1")
    );
}
