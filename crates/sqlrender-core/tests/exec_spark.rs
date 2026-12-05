//! Runs the `fixtures/exec` scripts, translated for `spark`, with `spark-sql` and Delta Lake in
//! a Docker container.
//!
//! The tests are ignored unless asked for (`--include-ignored`) and need `SPARK_CONTAINER`, the
//! name of a running `apache/spark:3.5.x` container (Scala 2.12), e.g.
//!
//! ```text
//! docker run -d --name spark apache/spark:3.5.3 sleep infinity
//! SPARK_CONTAINER=spark cargo test -p sqlrender-core --test exec_spark -- --include-ignored
//! ```
//!
//! `spark-sql` fetches Delta Lake (`io.delta:delta-spark_2.12`, [`DELTA`]) from Maven Central on
//! its first run, into `/tmp/.ivy2` in the container. SqlRender's Spark SQL creates every table
//! `USING DELTA`, so Delta's SQL extension and catalog are switched on.
//!
//! **Isolation.** Each script runs in a `spark-sql` of its own, one at a time (each starts a
//! JVM), in a fresh directory of the container holding its own metastore and warehouse, which
//! is removed afterwards. The script's tables, its emulated temp tables (temp emulation schema
//! `sqlrender`) included, live in database `sqlrender`, created first.
//!
//! Three scripts stay ignored, for SqlRender's `DATEDIFF` on Spark (kept as written, so Spark's
//! own `DATEDIFF`/`timestampdiff` reads it): `obs_periods` (`year`), `datediff_month_boundary`
//! (`month`) and `datediff_time_units` (time units; abbreviations such as `hh` fail outright).
//! Spark counts whole units elapsed where SQL Server counts the boundaries crossed.
//!
//! **Cells.** `spark-sql` prints each result as tab-separated text with a header line, `NULL`
//! for NULL; dates print `YYYY-MM-DD` and timestamps `YYYY-MM-DD hh:mm:ss`.

mod common;
use common::cli_exec::{result_lines, run_script, with_result_marker, RESULT_MARKER};
use common::exec::{assert_result, load_script, prepare_statements};
use sqlrender_core::{generate_session_id, translate, TargetDialect, TranslateOptions};
use std::sync::Mutex;

/// The Delta Lake release for Spark 3.5 (Scala 2.12).
const DELTA: &str = "io.delta:delta-spark_2.12:3.2.1";

/// The database holding each script's tables.
const SCHEMA: &str = "sqlrender";

/// One `spark-sql` at a time.
static SERIAL: Mutex<()> = Mutex::new(());

fn container() -> String {
    std::env::var("SPARK_CONTAINER")
        .expect("SPARK_CONTAINER must name a running apache/spark:3.5 container")
}

/// The `spark-sql` command line, run in `dir` (created first) and reading the script from
/// standard input.
fn cli(dir: &str) -> String {
    format!(
        "mkdir -p {dir} && cd {dir} && exec /opt/spark/bin/spark-sql \
         --packages {DELTA} \
         --conf spark.jars.ivy=/tmp/.ivy2 \
         --conf spark.sql.extensions=io.delta.sql.DeltaSparkSessionExtension \
         --conf spark.sql.catalog.spark_catalog=org.apache.spark.sql.delta.catalog.DeltaCatalog \
         --hiveconf hive.cli.print.header=true \
         -f /dev/stdin"
    )
}

fn cell(v: &str) -> Option<String> {
    (v != "NULL").then(|| v.to_string())
}

fn run(name: &str) {
    let container = container();
    let session = generate_session_id();
    let opts = TranslateOptions::new()
        .with_temp_emulation_schema(SCHEMA)
        .with_session_id(session.clone());
    let script = load_script(name);
    let mut stmts = vec![format!("CREATE DATABASE IF NOT EXISTS {SCHEMA}")];
    stmts.extend(prepare_statements(
        &script,
        TargetDialect::Spark,
        SCHEMA,
        &opts,
    ));
    let sql = with_result_marker(&stmts);
    let dir = format!("/tmp/sqlrender-exec/{name}-{session}");
    let result = {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let result = run_script(&container, &["sh", "-c", &cli(&dir)], &sql);
        run_script(&container, &["rm", "-rf", &dir], "")
            .unwrap_or_else(|e| panic!("remove {dir}: {e}"));
        result
    };
    let rows = result.unwrap_or_else(|e| panic!("{name} on spark: {e}\nscript:\n{sql}"));
    let actual = rows
        .iter()
        .map(|r| r.iter().map(|c| cell(c)).collect())
        .collect();
    assert_result(&script, "spark", actual);
}

macro_rules! exec_tests {
    ($($name:ident),*) => {$(
        #[test]
        #[ignore = "needs SPARK_CONTAINER; run with --include-ignored"]
        fn $name() { run(stringify!($name)); }
    )*};
}

exec_tests!(
    concept_labels,
    visit_windows,
    drug_totals,
    dateadd_month_end
);

#[test]
#[ignore = "DATEDIFF(year): Spark counts whole years elapsed (kept as written, SqlRender parity) \
            vs SQL Server boundary counting: 2018-12-31 to 2020-01-31 is 1, not 2"]
fn obs_periods() {
    run("obs_periods");
}

#[test]
#[ignore = "DATEDIFF(month): Spark counts whole months elapsed (kept as written, SqlRender parity) \
            vs SQL Server boundary counting"]
fn datediff_month_boundary() {
    run("datediff_month_boundary");
}

#[test]
#[ignore = "DATEDIFF(hh|mi|s|n|ss): kept as written (SqlRender parity), Spark rejects the \
            abbreviations; DATEDIFF(hour|minute|second) counts whole units elapsed, not boundaries"]
fn datediff_time_units() {
    run("datediff_time_units");
}

/// The rows (header first) of the last statement of `tsql`, translated for spark (temp
/// emulation schema [`SCHEMA`]) and run in a `spark-sql` of its own.
fn rows(tsql: &str) -> Vec<Vec<Option<String>>> {
    let session = generate_session_id();
    let opts = TranslateOptions::new()
        .with_temp_emulation_schema(SCHEMA)
        .with_session_id(session.clone());
    let out = translate(tsql, TargetDialect::Spark, &opts)
        .unwrap_or_else(|e| panic!("translate {tsql}: {e}"));
    let mut stmts = vec![
        format!("CREATE DATABASE IF NOT EXISTS {SCHEMA}"),
        format!("USE {SCHEMA}"),
    ];
    stmts.extend(
        sqlrender_core::split::split_sql(&out)
            .into_iter()
            .map(|s| s.trim().trim_end_matches(';').to_string())
            .filter(|s| !s.is_empty()),
    );
    let sql = with_result_marker(&stmts);
    let dir = format!("/tmp/sqlrender-exec/rows-{session}");
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let result = run_script(&container(), &["sh", "-c", &cli(&dir)], &sql);
    run_script(&container(), &["rm", "-rf", &dir], "")
        .unwrap_or_else(|e| panic!("remove {dir}: {e}"));
    result
        .unwrap_or_else(|e| panic!("on spark: {e}\nscript:\n{sql}"))
        .iter()
        .map(|r| r.iter().map(|c| cell(c)).collect())
        .collect()
}

/// Statements where the translation differs from SqlRender's or that are not in the scripts:
/// - `CREATE TABLE #t LIKE s`: SqlRender's `DROP TABLE IF EXISTS` first, then the table (twice
///   in a row);
/// - a backslash in a string literal, which Spark reads as an escape (`'a\b'` is `a` and a
///   backspace): SqlRender doubles it only in a literal holding a quote, here every literal;
/// - `NVARCHAR(n)` / `TEXT` as `STRING` (SqlRender keeps them, Spark has neither);
/// - a global temp name `##g` with a temp emulation schema, the schema written once (SqlRender
///   writes `<schema>.<session><schema>.<session>g`, which Spark reads as a catalog).
#[test]
#[ignore = "needs SPARK_CONTAINER; run with --include-ignored"]
fn statements() {
    let like = "CREATE TABLE #t LIKE s;";
    assert_eq!(
        rows(&format!(
            "CREATE TABLE s (a INT) ; {like} {like} INSERT INTO #t SELECT 1; \
             SELECT a, 'a\\b' AS v, LENGTH('a\\b') AS n FROM #t;"
        )),
        vec![
            vec![Some("a".into()), Some("v".into()), Some("n".into())],
            vec![Some("1".into()), Some("a\\b".into()), Some("3".into())]
        ]
    );
    assert_eq!(
        rows(
            "CREATE TABLE ##g (a NVARCHAR(10), b TEXT); INSERT INTO ##g SELECT 'x', 'y'; \
             SELECT a, b FROM ##g;"
        ),
        vec![
            vec![Some("a".into()), Some("b".into())],
            vec![Some("x".into()), Some("y".into())]
        ]
    );
}

/// The script layout and output parsing, without a container.
#[test]
fn offline() {
    let sql = with_result_marker(&["CREATE TABLE t (a INT)".into(), "SELECT a FROM t".into()]);
    assert_eq!(
        sql,
        format!("CREATE TABLE t (a INT);\nSELECT '{RESULT_MARKER}';\nSELECT a FROM t;\n")
    );
    let stdout = format!("noise\n{RESULT_MARKER}\n{RESULT_MARKER}\na\tb\n1\tNULL\n\n");
    let rows = result_lines(&stdout);
    assert_eq!(rows, vec![vec!["a", "b"], vec!["1", "NULL"]]);
    assert_eq!(cell(&rows[1][1]), None);
    assert_eq!(result_lines("x\n"), vec![vec!["x"]]);
}
