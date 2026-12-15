//! Runs the `fixtures/exec` scripts, translated for `iris`, through an IRIS terminal session
//! (`iris session`) in an InterSystems IRIS Community Docker container, and checks on IRIS
//! where the translation differs from SqlRender's.
//!
//! The tests are ignored unless asked for (`--include-ignored`) and need `IRIS_CONTAINER`, the
//! name of a running `intersystems/iris-community` container, e.g.
//!
//! ```text
//! docker run -d --name iris intersystems/iris-community:2026.1
//! IRIS_CONTAINER=iris cargo test -p sqlrender-core --test exec_iris -- --include-ignored
//! ```
//!
//! **Client.** IRIS has no SQL shell that reads a script from standard input, so each
//! statement becomes one line of ObjectScript for the terminal (`iris session IRIS -U USER`,
//! [`object_script`]): it runs the statement with `%SQL.Statement`, prints a result set as
//! tab-separated lines with a header line (`NULL` for NULL, an empty string as nothing), and on
//! an error prints `OHDSI_ERROR <SQLCODE> <message>` and ends the process with exit status 1.
//!
//! **Isolation.** Each script runs in a terminal session of its own, one at a time, in a schema
//! of its own (`sqlrender_<session id>`, also the temp emulation schema, so the emulated temp
//! tables live there too), dropped with its tables afterwards.

mod common;
use common::cli_exec::{result_lines, run_script, RESULT_MARKER};
use common::exec::{assert_result, load_script, prepare_statements};
use sqlrender_core::{generate_session_id, translate, TargetDialect, TranslateOptions};
use std::sync::Mutex;

/// One terminal session at a time.
static SERIAL: Mutex<()> = Mutex::new(());

fn container() -> String {
    std::env::var("IRIS_CONTAINER")
        .expect("IRIS_CONTAINER must name a running intersystems/iris-community container")
}

/// The IRIS terminal in the `USER` namespace, reading ObjectScript from standard input.
const CLI: &[&str] = &["iris", "session", "IRIS", "-U", "USER"];

/// The most characters of SQL one terminal line carries. The terminal drops a longer line
/// without a word (a 2000-row `INSERT` did nothing), so a long statement is built up in the
/// variable `q` over several lines.
const CHUNK: usize = 8000;

/// The lines of ObjectScript that run `sql` (one statement, without its `;`) and print its
/// result set, if any (see the module docs): `sql` put into `q` piece by piece, then one line
/// that runs `q`.
///
/// A statement that fails with SQLCODE -400 `<INVALID OREF>` runs once more in the same
/// session: IRIS 2026.1 sometimes fails so in the `%OnNew` of a newly compiled cached query
/// (`%sqlcq.USER.cls3`), in CI on most runs since 2026-12-15 and locally in 7 of 16 fresh
/// containers with `--cpus 0.25`; the second run of the compiled query succeeded in all 7.
fn statement_line(sql: &str) -> String {
    let sql = sql.replace(['\r', '\n'], " ");
    let chars: Vec<char> = sql.chars().collect();
    let mut lines: Vec<String> = chars
        .chunks(CHUNK)
        .enumerate()
        .map(|(i, piece)| {
            let piece = piece.iter().collect::<String>().replace('"', "\"\"");
            let head = if i == 0 { "" } else { "q_" };
            format!("set q={head}\"{piece}\"")
        })
        .collect();
    if lines.is_empty() {
        lines.push("set q=\"\"".into());
    }
    lines.push(
        "try { for a=1:1:2 { set st=##class(%SQL.Statement).%New(1) \
         set rs=st.%ExecDirect(.st,q) \
         quit:'((rs.%SQLCODE=-400)&&(rs.%Message[\"<INVALID OREF>\")&&(a=1)) } \
         if rs.%SQLCODE<0 { write !,\"OHDSI_ERROR \",rs.%SQLCODE,\" \",rs.%Message,! \
         do $system.Process.Terminate(,1) } \
         if rs.%StatementType=1 { set md=rs.%GetMetadata(),n=md.columns.Count() \
         for i=1:1:n { write:i>1 $c(9) write md.columns.GetAt(i).colName } write ! \
         while rs.%Next() { for i=1:1:n { write:i>1 $c(9) set v=rs.%GetData(i) \
         write $s(v=$c(0):\"\",v=\"\":\"NULL\",1:v) } write ! } } } \
         catch e { write !,\"OHDSI_ERROR \",e.DisplayString(),! \
         do $system.Process.Terminate(,1) }"
            .into(),
    );
    lines.join("\n")
}

/// `statements` (without their `;`) as ObjectScript for the terminal ([`statement_line`] for
/// each), then `halt`.
fn object_script(statements: &[String]) -> String {
    let mut out = String::new();
    for s in statements {
        out.push_str(&statement_line(s));
        out.push('\n');
    }
    out.push_str("halt\n");
    out
}

/// `statements` with `cli_exec::with_result_marker`'s `SELECT '<marker>'` before the last one.
fn marked(statements: &[String]) -> Vec<String> {
    let mut out = statements.to_vec();
    let last = out.len().saturating_sub(1);
    out.insert(last, format!("SELECT '{RESULT_MARKER}'"));
    out
}

/// ObjectScript that drops the schema `schema` with its tables. `DROP SCHEMA … CASCADE` keeps
/// global temporary tables, so each table is dropped first.
fn cleanup_script(schema: &str) -> String {
    format!(
        "set rs=##class(%SQL.Statement).%ExecDirect(,\"SELECT TABLE_NAME FROM \
         INFORMATION_SCHEMA.TABLES WHERE TABLE_SCHEMA = '{schema}'\") \
         while rs.%Next() {{ set t=rs.%GetData(1) \
         set r=##class(%SQL.Statement).%ExecDirect(,\"DROP TABLE {schema}.\"_t) \
         if r.%SQLCODE<0 {{ write !,\"OHDSI_ERROR \",r.%Message,! do $system.Process.Terminate(,1) }} }}\n{}",
        object_script(&[format!("DROP SCHEMA IF EXISTS {schema} CASCADE")])
    )
}

/// The terminal's own lines: its prompt and its banner.
fn is_terminal_line(line: &[String]) -> bool {
    line.len() == 1 && (line[0] == "USER>" || line[0].starts_with("Node: "))
}

/// Runs `statements` (without their `;`) in a schema of their own, `schema`, and returns the
/// rows of the last one (header first).
fn run_in(schema: &str, statements: &[String]) -> Result<Vec<Vec<String>>, String> {
    let script = object_script(&marked(statements));
    let container = container();
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let result = run_script(&container, CLI, &script);
    run_script(&container, CLI, &cleanup_script(schema))
        .unwrap_or_else(|e| panic!("drop {schema}: {e}"));
    result
        .map(|rows| rows.into_iter().filter(|l| !is_terminal_line(l)).collect())
        .map_err(|e| format!("{e}\nstatements:\n{}", statements.join(";\n")))
}

fn cell(v: &str) -> Option<String> {
    (v != "NULL").then(|| v.to_string())
}

fn options(schema: &str) -> TranslateOptions {
    TranslateOptions::new()
        .with_session_id(generate_session_id())
        .with_temp_emulation_schema(schema)
}

/// The script `name`, translated and run: its result rows (header first), or the error.
fn result(name: &str) -> Result<Vec<Vec<Option<String>>>, String> {
    let schema = format!("sqlrender_{}", generate_session_id());
    let script = load_script(name);
    let stmts = prepare_statements(&script, TargetDialect::Iris, &schema, &options(&schema));
    let rows = run_in(&schema, &stmts)?;
    Ok(rows
        .iter()
        .map(|r| r.iter().map(|c| cell(c)).collect())
        .collect())
}

fn run(name: &str) {
    let actual = result(name).unwrap_or_else(|e| panic!("{name} on iris: {e}"));
    assert_result(&load_script(name), "iris", actual);
}

macro_rules! exec_tests {
    ($($name:ident),*) => {$(
        #[test]
        #[ignore = "needs IRIS_CONTAINER; run with --include-ignored"]
        fn $name() { run(stringify!($name)); }
    )*};
}

exec_tests!(
    concept_labels,
    drug_totals,
    obs_periods,
    visit_windows,
    dateadd_month_end,
    datediff_month_boundary,
    datediff_time_units
);

/// The translation of `tsql` (one statement or a script) for a schema of its own, split into
/// statements without their `;` and comment lines.
fn iris(tsql: &str, schema: &str) -> Vec<String> {
    let out = translate(tsql, TargetDialect::Iris, &options(schema))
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

/// The rows (without the header) of the last statement of `tsql`, translated and run in a
/// schema of its own (`@s` names it in `tsql`).
fn rows(tsql: &str) -> Vec<Vec<Option<String>>> {
    let schema = format!("sqlrender_{}", generate_session_id());
    let stmts = iris(&tsql.replace("@s", &schema), &schema);
    let rows = run_in(&schema, &stmts).unwrap_or_else(|e| panic!("on iris: {e}"));
    rows.iter()
        .skip(1)
        .map(|r| r.iter().map(|c| cell(c)).collect())
        .collect()
}

/// Whether `statements` (IRIS SQL, run as written) fail on IRIS.
fn fails(statements: &[&str]) -> bool {
    let schema = format!("sqlrender_{}", generate_session_id());
    let statements: Vec<String> = statements
        .iter()
        .map(|s| s.replace("@s", &schema))
        .collect();
    run_in(&schema, &statements).is_err()
}

fn some(v: &str) -> Option<String> {
    Some(v.to_string())
}

/// The translations that differ from SqlRender's (see `transforms/iris.rs`): ours runs on
/// IRIS with the SQL Server answer; SqlRender's output (SqlRender 1.20.0) fails.
#[test]
#[ignore = "needs IRIS_CONTAINER; run with --include-ignored"]
fn differences_from_sqlrender() {
    let table = "CREATE TABLE @s.t (a VARCHAR(5), b INT); \
                 INSERT INTO @s.t VALUES ('x', 1); INSERT INTO @s.t VALUES ('X', 2);";
    // `SELECT DISTINCT` of a literal, an alias without `AS`, and `TOP n`.
    assert_eq!(
        rows(&format!(
            "{table} SELECT DISTINCT TOP 5 'k' AS 'y', a c FROM @s.t ORDER BY c;"
        )),
        vec![vec![some("k"), some("X")], vec![some("k"), some("x")]]
    );
    assert!(fails(&["SELECT DISTINCT %EXACT('k') AS 'y'"]));
    assert!(fails(&[
        "CREATE TABLE @s.t (a VARCHAR(5))",
        "SELECT DISTINCT %EXACT(a c) AS a c FROM @s.t"
    ]));
    assert!(fails(&[
        "CREATE TABLE @s.t (a VARCHAR(5))",
        "SELECT DISTINCT %EXACT(TOP 5 a) AS TOP 5 a FROM @s.t"
    ]));
    // `CONVERT(DATE, a, 112)` as written; SqlRender's `TO_DATE(a, 112, 'YYYYMMDD')`.
    assert_eq!(
        rows("SELECT CONVERT(DATE, '20200131', 112) AS d;"),
        vec![vec![some("2020-01-31")]]
    );
    assert!(fails(&["SELECT TO_DATE('20200131', 112, 'YYYYMMDD') AS d"]));
    // A table hint is dropped; SqlRender keeps it.
    assert_eq!(
        rows(&format!(
            "{table} SELECT b FROM @s.t WITH (NOLOCK) WHERE b = 1;"
        )),
        vec![vec![some("1")]]
    );
    assert!(fails(&[
        "CREATE TABLE @s.t (a VARCHAR(5))",
        "SELECT a FROM @s.t WITH (NOLOCK)"
    ]));
    // `IF OBJECT_ID(…) IS NULL CREATE TABLE #t`; SqlRender leaves the `IF` in front.
    assert_eq!(
        rows(
            "IF OBJECT_ID('tempdb..#t', 'U') IS NULL CREATE TABLE #t (a INT); \
             INSERT INTO #t VALUES (1); SELECT a FROM #t;"
        ),
        vec![vec![some("1")]]
    );
    // `drvd.a` names the table SqlRender's `values_table` row makes.
    assert_eq!(
        rows("SELECT drvd.a FROM (VALUES (1, 2)) AS drvd(a, b);"),
        vec![vec![some("1")]]
    );
    assert!(fails(&[
        "SELECT drvd.a FROM ((SELECT NULL AS a, NULL AS b WHERE (0 = 1)) \
         UNION ALL (SELECT 1, 2)) AS values_table"
    ]));
    // A multi-row `VALUES` is `SELECT … UNION ALL SELECT …`; SqlRender keeps it.
    assert_eq!(
        rows("CREATE TABLE @s.t (a INT); INSERT INTO @s.t (a) VALUES (1), (2); SELECT SUM(a) AS n FROM @s.t;"),
        vec![vec![some("3")]]
    );
    assert!(fails(&[
        "CREATE TABLE @s.t (a INT)",
        "INSERT INTO @s.t (a) VALUES (1), (2)"
    ]));
    // `[a b]` is `"a b"`.
    assert_eq!(
        rows("CREATE TABLE @s.u ([a b] INT); INSERT INTO @s.u VALUES (3); SELECT [a b] FROM @s.u;"),
        vec![vec![some("3")]]
    );
    assert!(fails(&["CREATE TABLE @s.u ([a b] INT)"]));
}

/// SqlRender's iris rules, as translated here, on IRIS: temp tables, `%EXACT`, the statement
/// rules.
/// A long multi-row `VALUES` (`SELECT … UNION ALL …` on IRIS), longer than one terminal line.
/// 1500 rows: IRIS 2026.1's SQL compiler crashes the process (signal 11) on a `UNION ALL` of
/// about 2000 branches, so a longer `INSERT` translates (see `transforms/iris.rs`) but does
/// not run.
#[test]
#[ignore = "needs IRIS_CONTAINER; run with --include-ignored"]
fn many_values_rows() {
    let n = 1500;
    let values = (1..=n)
        .map(|i| format!("({i})"))
        .collect::<Vec<_>>()
        .join(", ");
    assert_eq!(
        rows(&format!(
            "CREATE TABLE @s.t (a INT); INSERT INTO @s.t (a) VALUES {values}; \
             SELECT COUNT(*) AS n, SUM(a) AS total FROM @s.t;"
        )),
        vec![vec![some("1500"), some("1125750")]]
    );
}

#[test]
#[ignore = "needs IRIS_CONTAINER; run with --include-ignored"]
fn sqlrender_rules() {
    // Global temp tables, `#` qualifiers, a multi-row `VALUES`, `GROUP BY %EXACT` keeping
    // the case apart (IRIS's default collation compares strings without it).
    assert_eq!(
        rows(
            "CREATE TABLE #t (a VARCHAR(5), b INT); \
             INSERT INTO #t VALUES ('x', 1), ('X', 2), ('x', 3); \
             SELECT #t.a, #t.b INTO ##g FROM #t; \
             SELECT ##g.a, COUNT(*) AS n FROM ##g GROUP BY ##g.a ORDER BY n;"
        ),
        vec![vec![some("X"), some("1")], vec![some("x"), some("2")]]
    );
    // The statement rules.
    assert_eq!(
        rows(
            "CREATE TABLE @s.t (a INT); ALTER TABLE @s.t ADD c INT, d VARCHAR(5); \
             ALTER TABLE @s.t ALTER COLUMN c BIGINT; CREATE CLUSTERED INDEX i ON @s.t (a); \
             INSERT INTO @s.t VALUES (1, 2, 'z'); UPDATE STATISTICS @s.t; \
             DROP INDEX i ON @s.t; TRUNCATE TABLE @s.t; INSERT INTO @s.t VALUES (3, 4, 'w'); \
             SELECT a, c, d FROM @s.t;"
        ),
        vec![vec![some("3"), some("4"), some("w")]]
    );
    // Functions and dates.
    assert_eq!(
        rows(
            "SELECT COALESCE(NULL, DATEADD(day, 1, '2020-01-31')) AS a, \
             DATEADD(month, 1, '2020-01-15') AS b, EOMONTH('2020-02-03') AS c, \
             DATEFROMPARTS(2020, 1, 2) AS d, IIF(1 > 0, 'p', 'q') AS e, CONCAT('r', 's') + 'a' AS i, \
             LEN(NEWID()) AS f, CAST('20200304' AS DATE) AS g, COUNT_BIG(*) AS h;"
        ),
        vec![vec![
            some("2020-02-01"),
            // `DATEADD(month, …)`: no `TO_DATE` (SqlRender's row has `m` and `mm` only).
            some("2020-02-15 00:00:00"),
            some("2020-02-29"),
            some("2020-01-02"),
            some("p"),
            some("rsa"),
            some("36"),
            some("2020-03-04"),
            some("1"),
        ]]
    );
}

/// `TRUE` / `FALSE` on IRIS as translated: T-SQL's `1` / `0` (IRIS has no boolean-literal
/// target profile, see `ohdsi_dialect::has_boolean_literals`), with SQL Server's answer.
#[test]
#[ignore = "needs IRIS_CONTAINER; run with --include-ignored"]
fn boolean_literals() {
    assert_eq!(
        rows(
            "CREATE TABLE @s.t (id INT, b BIT); \
             INSERT INTO @s.t (id, b) VALUES (1, TRUE); INSERT INTO @s.t (id, b) VALUES (2, FALSE); \
             SELECT id, CASE WHEN TRUE THEN 1 ELSE 0 END AS c FROM @s.t \
             WHERE b = TRUE AND NOT FALSE ORDER BY id;"
        ),
        vec![vec![some("1"), some("1")]]
    );
}

/// `statements` (IRIS SQL, run as written) on IRIS: `None` if they run, else the error.
fn error(statements: &[&str]) -> Option<String> {
    let schema = format!("sqlrender_{}", generate_session_id());
    let statements: Vec<String> = statements
        .iter()
        .map(|s| s.replace("@s", &schema))
        .collect();
    run_in(&schema, &statements).err()
}

/// `TRUE` / `FALSE` as SqlRender writes them for IRIS (it passes them through): IRIS rejects
/// them, which is why IRIS keeps `1` / `0`. Each probe has a control, the same statements with
/// `1` / `0`, which must run, so a probe's failure is IRIS's SQL error on the literal (an
/// `OHDSI_ERROR <SQLCODE> <message>` line), not the setup or the container; each probe's
/// error is printed. Each probe that IRIS runs is listed: if any does, IRIS reads the literals
/// and should get them as written, like the other targets with boolean literals.
#[test]
#[ignore = "needs IRIS_CONTAINER; run with --include-ignored"]
fn boolean_literals_as_written() {
    let probes: &[(&[&str], &[&str])] = &[
        (
            &[
                "CREATE TABLE @s.t (id INT, b BIT)",
                "INSERT INTO @s.t (id, b) VALUES (1, TRUE)",
            ],
            &[
                "CREATE TABLE @s.t (id INT, b BIT)",
                "INSERT INTO @s.t (id, b) VALUES (1, 1)",
            ],
        ),
        (
            &[
                "CREATE TABLE @s.t (id INT, b BIT)",
                "SELECT id FROM @s.t WHERE b = FALSE",
            ],
            &[
                "CREATE TABLE @s.t (id INT, b BIT)",
                "SELECT id FROM @s.t WHERE b = 0",
            ],
        ),
        (&["SELECT TRUE AS a"], &["SELECT 1 AS a"]),
        (
            &["SELECT CASE WHEN TRUE THEN 1 ELSE 0 END AS c"],
            &["SELECT CASE WHEN 1 = 1 THEN 1 ELSE 0 END AS c"],
        ),
    ];
    let mut accepted = Vec::new();
    let mut wrong = Vec::new();
    for (probe, control) in probes {
        if let Some(e) = error(control) {
            wrong.push(format!("control {} fails: {e}", control.join("; ")));
            continue;
        }
        match error(probe) {
            None => accepted.push(probe.join("; ")),
            Some(e) => {
                // The terminal's output, without the statements `run_in` appends.
                let output = e.split("\nstatements:\n").next().unwrap_or(&e);
                let sql_error = output
                    .lines()
                    .find(|l| l.contains("OHDSI_ERROR"))
                    .map(str::trim);
                println!("{}\n  -> {}", probe.join("; "), sql_error.unwrap_or(output));
                if sql_error.is_none() {
                    wrong.push(format!("{}: not an IRIS SQL error: {e}", probe.join("; ")));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    assert!(
        accepted.is_empty(),
        "IRIS runs TRUE / FALSE as written:\n{}",
        accepted.join("\n")
    );
}

/// The script layout and output parsing, without a container.
#[test]
fn offline() {
    let stmts = marked(&["CREATE TABLE t (a INT)".into(), "SELECT a FROM t".into()]);
    assert_eq!(
        stmts,
        vec![
            "CREATE TABLE t (a INT)".to_string(),
            format!("SELECT '{RESULT_MARKER}'"),
            "SELECT a FROM t".to_string(),
        ]
    );
    let line = statement_line("SELECT \"a\"\nFROM t");
    assert!(
        line.starts_with("set q=\"SELECT \"\"a\"\" FROM t\"\ntry {"),
        "{line}"
    );
    assert!(line.contains("%ExecDirect(.st,q)"), "{line}");
    let long = format!("SELECT '{}'", "\"".repeat(CHUNK));
    let script = statement_line(&long);
    let lines: Vec<&str> = script.lines().collect();
    assert_eq!(lines.len(), 3);
    assert!(lines[1].starts_with("set q=q_\""), "{}", lines[1]);
    let stdout = format!(
        "\nNode: x, Instance: IRIS\n\nUSER>\nHostVar_1\n{RESULT_MARKER}\n\nUSER>\n\
         a\tb\n2020-01-01\tNULL\n\nUSER>\n"
    );
    let rows: Vec<Vec<String>> = result_lines(&stdout)
        .into_iter()
        .filter(|l| !is_terminal_line(l))
        .collect();
    assert_eq!(rows, vec![vec!["a", "b"], vec!["2020-01-01", "NULL"]]);
    assert_eq!(cell(&rows[1][1]), None);
}
