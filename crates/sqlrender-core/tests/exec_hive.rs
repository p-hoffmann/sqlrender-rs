//! Runs the `fixtures/exec` scripts, translated for `hive`, with `beeline` against HiveServer2 in
//! a Docker container, and checks on Hive where the translation differs from SqlRender's.
//!
//! The tests are ignored unless asked for (`--include-ignored`) and need `HIVE_CONTAINER`, the
//! name of a running `apache/hive:4.0.x` container serving HiveServer2, e.g.
//!
//! ```text
//! docker run -d --name hive -e SERVICE_NAME=hiveserver2 apache/hive:4.0.1
//! HIVE_CONTAINER=hive cargo test -p sqlrender-core --test exec_hive -- --include-ignored
//! ```
//!
//! **Isolation.** Each script runs in a `beeline` session of its own, one at a time, in a
//! database of its own (`sqlrender_<session id>`), dropped with its tables afterwards. Hive's
//! temp tables (SqlRender's `#t` on Hive) live as long as the session.
//!
//! Four scripts fail or give a result other than SQL Server's, each because of SqlRender's
//! translation: `visit_windows`, `dateadd_month_end`, `datediff_month_boundary` and
//! `datediff_time_units`. [`known_gaps`] pins how, so every test here runs with
//! `--include-ignored` and nothing is skipped.
//!
//! **Cells.** `beeline --outputformat=tsv2` prints each result as tab-separated text with a
//! header line, `NULL` for NULL; timestamps print `YYYY-MM-DD hh:mm:ss.f`, read here without a
//! zero fraction. Header names are the bare column names
//! (`hive.resultset.use.unique.column.names=false`).

mod common;
use common::cli_exec::{result_lines, run_script, with_result_marker, RESULT_MARKER};
use common::exec::{assert_result, load_script, prepare_statements};
use sqlrender_core::{generate_session_id, translate, TargetDialect, TranslateOptions};
use std::sync::Mutex;

/// One `beeline` at a time.
static SERIAL: Mutex<()> = Mutex::new(());

fn container() -> String {
    std::env::var("HIVE_CONTAINER")
        .expect("HIVE_CONTAINER must name a running apache/hive:4.0 HiveServer2 container")
}

/// The `beeline` command line, reading the script from standard input.
const CLI: &[&str] = &[
    "beeline",
    "-u",
    "jdbc:hive2://localhost:10000",
    "--outputformat=tsv2",
    "--silent=true",
    "--hiveconf",
    "hive.resultset.use.unique.column.names=false",
    "-f",
    "/dev/stdin",
];

fn cell(v: &str) -> Option<String> {
    if v == "NULL" {
        return None;
    }
    // A timestamp's zero fraction (`2020-01-01 00:00:00.0`).
    Some(v.strip_suffix(".0").unwrap_or(v).to_string())
}

/// Runs `statements` (without their `;`) in a database of their own, `db`, and returns the
/// rows of the last one (header first).
fn run_in(db: &str, statements: &[String]) -> Result<Vec<Vec<String>>, String> {
    let mut all = vec![
        format!("CREATE DATABASE IF NOT EXISTS {db}"),
        format!("USE {db}"),
    ];
    all.extend(statements.iter().cloned());
    let sql = with_result_marker(&all);
    let container = container();
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let result = run_script(&container, CLI, &sql);
    run_script(
        &container,
        CLI,
        &format!("DROP DATABASE IF EXISTS {db} CASCADE;\n"),
    )
    .unwrap_or_else(|e| panic!("drop {db}: {e}"));
    result.map_err(|e| format!("{e}\nscript:\n{sql}"))
}

/// The script `name`, translated and run: its result rows (header first), or the error.
fn result(name: &str) -> Result<Vec<Vec<Option<String>>>, String> {
    let session = generate_session_id();
    let db = format!("sqlrender_{session}");
    let opts = TranslateOptions::new().with_session_id(session);
    let script = load_script(name);
    let stmts = prepare_statements(&script, TargetDialect::Hive, &db, &opts);
    let rows = run_in(&db, &stmts)?;
    Ok(rows
        .iter()
        .map(|r| r.iter().map(|c| cell(c)).collect())
        .collect())
}

fn run(name: &str) {
    let actual = result(name).unwrap_or_else(|e| panic!("{name} on hive: {e}"));
    assert_result(&load_script(name), "hive", actual);
}

macro_rules! exec_tests {
    ($($name:ident),*) => {$(
        #[test]
        #[ignore = "needs HIVE_CONTAINER; run with --include-ignored"]
        fn $name() { run(stringify!($name)); }
    )*};
}

exec_tests!(concept_labels, drug_totals, obs_periods);

/// The scripts that fail on Hive or give a result other than SQL Server's, each because of
/// SqlRender's translation, as they do now: when one starts to pass, it moves to
/// `exec_tests!`.
#[test]
#[ignore = "needs HIVE_CONTAINER; run with --include-ignored"]
fn known_gaps() {
    let rows = |v: &[&[&str]]| -> Vec<Vec<Option<String>>> {
        v.iter()
            .map(|r| r.iter().map(|c| some(c)).collect())
            .collect()
    };
    // `#rollup` is `rollup` (SqlRender parity), a reserved word in Hive. With the table
    // renamed the script gives the expected result.
    let err = result("visit_windows").unwrap_err();
    assert!(err.contains("'rollup'"), "{err}");
    // Hive's ADD_MONTHS (SqlRender's translation) maps a month's last day to the next month's
    // last day, as Oracle's does; SQL Server keeps the day (2019-12-30, 2019-05-30, 2020-03-29).
    assert_eq!(
        result("dateadd_month_end").unwrap(),
        rows(&[
            &["span_id", "shifted"],
            &["1", "2019-12-31 00:00:00"],
            &["2", "2019-05-31 00:00:00"],
            &["3", "2020-03-31 00:00:00"],
        ])
    );
    // DATEDIFF(month) as MONTHS_BETWEEN truncated (SqlRender parity) counts whole months
    // elapsed; SQL Server counts the boundaries crossed (1, 13).
    assert_eq!(
        result("datediff_month_boundary").unwrap(),
        rows(&[&["span_id", "months_diff"], &["1", "0"], &["2", "12"]])
    );
    // DATEDIFF(hour | minute | second) and the abbreviations stay as written (SqlRender
    // parity), which Hive rejects.
    let err = result("datediff_time_units").unwrap_err();
    assert!(err.contains("'hour'"), "{err}");
}

/// The translation of `tsql` (one statement or a script), split into statements without their
/// `;` and comment lines (a hint line, SqlRender's comments).
fn hive(tsql: &str) -> Vec<String> {
    let out = translate(
        tsql,
        TargetDialect::Hive,
        &TranslateOptions::new().with_session_id("abcdefgh"),
    )
    .unwrap_or_else(|e| panic!("translate {tsql}: {e}"));
    sqlrender_core::split::split_sql(&out)
        .into_iter()
        .map(|s| {
            let code: Vec<&str> = s
                .lines()
                .filter(|l| !l.trim_start().starts_with("--"))
                .collect();
            code.join("\n")
                .trim()
                .trim_end_matches(';')
                .trim()
                .to_string()
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// The rows (without the header) of the last of `statements`, run in a database of their own.
fn rows(statements: &[String]) -> Vec<Vec<Option<String>>> {
    let db = format!("sqlrender_{}", generate_session_id());
    let rows = run_in(&db, statements).unwrap_or_else(|e| panic!("on hive: {e}"));
    rows.iter()
        .skip(1)
        .map(|r| r.iter().map(|c| cell(c)).collect())
        .collect()
}

/// Whether `statements` fail on Hive.
fn fails(statements: &[&str]) -> bool {
    let db = format!("sqlrender_{}", generate_session_id());
    let statements: Vec<String> = statements.iter().map(|s| s.to_string()).collect();
    run_in(&db, &statements).is_err()
}

fn some(v: &str) -> Option<String> {
    Some(v.to_string())
}

/// The translations that differ from SqlRender's (see `transforms/hive.rs`): ours gives the
/// SQL Server answer on Hive; SqlRender's output (recorded from SqlRender 1.20.0) fails or
/// gives a wrong result.
#[test]
#[ignore = "needs HIVE_CONTAINER; run with --include-ignored"]
fn differences_from_sqlrender() {
    // DATEPART(year | month | day, d) is the part of `d` (deliberate difference); SqlRender's
    // `year(from_unixtime(unix_timestamp()))` is the current year, whatever `d` is.
    let mut stmts = hive("CREATE TABLE t (d DATETIME);");
    stmts.push("INSERT INTO t VALUES ('2001-02-03 00:00:00')".into());
    stmts.extend(hive(
        "SELECT DATEPART(YEAR, d) AS y, DATEPART(MONTH, d) AS m, DATEPART(DAY, d) AS dd, \
         'a' + 'b' AS ab, LOG(8, 2) AS lg FROM t;",
    ));
    assert_eq!(
        rows(&stmts),
        vec![vec![
            some("2001"),
            some("2"),
            some("3"),
            some("ab"),
            some("3")
        ]]
    );
    let sqlrender = rows(&[
        "CREATE TABLE t (d TIMESTAMP)".into(),
        "INSERT INTO t VALUES ('2001-02-03 00:00:00')".into(),
        // SqlRender's DATEPART and `+` rows.
        "SELECT year(from_unixtime(unix_timestamp())) AS y, 'a' + 'b' AS ab FROM t".into(),
    ]);
    assert_ne!(sqlrender[0][0], some("2001"), "{sqlrender:?}");
    assert_eq!(sqlrender[0][1], None, "{sqlrender:?}");
    // SqlRender's `LOG(a, b)` row.
    assert!(fails(&["SELECT LN(8, 2)"]));

    // NVARCHAR, NCHAR and TEXT; SqlRender keeps them.
    let mut stmts = hive("CREATE TABLE t (a NVARCHAR(10), b NCHAR(2), c TEXT, d VARCHAR(MAX));");
    stmts.extend(hive("INSERT INTO t VALUES ('x', 'y', 'z', 'w');"));
    stmts.extend(hive("SELECT a + '-' + b + '-' + c + '-' + d AS v FROM t;"));
    assert_eq!(rows(&stmts), vec![vec![some("x-y-z-w")]]);
    assert!(fails(&["CREATE TABLE t (a NVARCHAR(10))"]));
    assert!(fails(&["CREATE TABLE t (c TEXT)"]));

    // `ALTER TABLE … ADD COLUMNS (…)`; SqlRender keeps `ADD c TIMESTAMP`.
    let mut stmts = hive("CREATE TABLE t (a INT); ALTER TABLE t ADD c DATETIME, e INT;");
    stmts.extend(hive(
        "INSERT INTO t VALUES (1, '2020-01-01', 2); SELECT a, c, e FROM t;",
    ));
    assert_eq!(
        rows(&stmts),
        vec![vec![some("1"), some("2020-01-01 00:00:00"), some("2")]]
    );
    assert!(fails(&[
        "CREATE TABLE t (a INT)",
        "ALTER TABLE t ADD c TIMESTAMP"
    ]));
    // `NOT NULL` is dropped there, as SqlRender does (and as in `CREATE TABLE`): Hive rejects it.
    let mut stmts = hive("CREATE TABLE t (a INT); ALTER TABLE t ADD c INT NOT NULL;");
    stmts.extend(hive("INSERT INTO t VALUES (1, 2); SELECT a, c FROM t;"));
    assert_eq!(rows(&stmts), vec![vec![some("1"), some("2")]]);
    assert!(fails(&[
        "CREATE TABLE t (a INT)",
        "ALTER TABLE t ADD COLUMNS (c INT NOT NULL)"
    ]));
    // Beyond SqlRender, which keeps `NOT NULL` for types outside its rows: dropped on every
    // added column.
    let mut stmts = hive(
        "CREATE TABLE t (a INT); \
         ALTER TABLE t ADD c DECIMAL(10,2) NOT NULL, d NVARCHAR(10) NOT NULL;",
    );
    stmts.extend(hive(
        "INSERT INTO t VALUES (1, 2.5, 'x'); SELECT a, c, d FROM t;",
    ));
    assert_eq!(rows(&stmts), vec![vec![some("1"), some("2.50"), some("x")]]);
    assert!(fails(&[
        "CREATE TABLE t (a INT)",
        "ALTER TABLE t ADD COLUMNS (c DECIMAL(10, 2) NOT NULL)"
    ]));

    // A global temp table `##g` is `g` everywhere; SqlRender keeps `##g` after its CREATE.
    let stmts = hive(
        "CREATE TABLE ##g (a INT); INSERT INTO ##g SELECT 1; \
         SELECT ##g.a FROM ##g;",
    );
    assert_eq!(rows(&stmts), vec![vec![some("1")]]);
    assert!(fails(&[
        "CREATE TEMPORARY TABLE IF NOT EXISTS g (a INT)",
        "SELECT ##g.a FROM ##g"
    ]));

    // `--HINT PARTITION(b)` partitions by the column `b`, with its type; SqlRender takes the
    // first column out and writes `PARTITIONED BY(b)`, without a type.
    let mut stmts = hive("--HINT PARTITION(b)\nCREATE TABLE t (a INT, b INT);");
    stmts.extend(hive(
        "INSERT INTO t (a, b) VALUES (1, 2); SELECT a, b FROM t;",
    ));
    assert_eq!(rows(&stmts), vec![vec![some("1"), some("2")]]);
    assert!(fails(&["CREATE TABLE t (b INT) PARTITIONED BY(b)"]));

    // A backslash in a literal is doubled: Hive reads `\` as an escape (`'a\b'` is `a` and a
    // backspace). SqlRender keeps it as written.
    assert_eq!(
        rows(&hive("SELECT 'a\\b' AS v, LEN('a\\b') AS n;")),
        vec![vec![some("a\\b"), some("3")]]
    );
    assert_eq!(
        rows(&["SELECT length('a\\b')".into()]),
        vec![vec![some("2")]]
    );

    // A CTE column list names the columns of the temp table the CTE becomes.
    let stmts = hive("WITH c (x) AS (SELECT 1) SELECT x INTO #t FROM c; SELECT x FROM #t;");
    assert_eq!(rows(&stmts), vec![vec![some("1")]]);
}

/// The script layout and output parsing, without a container.
#[test]
fn offline() {
    let sql = with_result_marker(&["CREATE TABLE t (a INT)".into(), "SELECT a FROM t".into()]);
    assert_eq!(
        sql,
        format!("CREATE TABLE t (a INT);\nSELECT '{RESULT_MARKER}';\nSELECT a FROM t;\n")
    );
    let stdout = format!("_c0\n{RESULT_MARKER}\na\tb\n2020-01-01 00:00:00.0\tNULL\n");
    let rows = result_lines(&stdout);
    assert_eq!(rows[1], vec!["2020-01-01 00:00:00.0", "NULL"]);
    assert_eq!(cell(&rows[1][0]), some("2020-01-01 00:00:00"));
    assert_eq!(cell(&rows[1][1]), None);
    assert_eq!(cell("1.5"), some("1.5"));
}
