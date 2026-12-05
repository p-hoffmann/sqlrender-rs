//! Runs the `fixtures/exec` scripts, translated for `bigquery`, on the BigQuery emulator
//! (`ghcr.io/goccy/bigquery-emulator`) through BigQuery's REST API (`jobs.query`).
//!
//! The tests are ignored unless asked for (`--include-ignored`) and need
//! `BIGQUERY_EMULATOR_URL`, the emulator's HTTP endpoint, with project [`PROJECT`], e.g.
//!
//! ```text
//! docker run -d --name bigquery -p 9050:9050 ghcr.io/goccy/bigquery-emulator:0.8.1 --project=test
//! BIGQUERY_EMULATOR_URL=http://localhost:9050 \
//!   cargo test -p sqlrender-core --test exec_bigquery -- --include-ignored
//! ```
//!
//! **Isolation.** Each script runs in a dataset of its own (`sqlrender_<script>_<session id>`),
//! created first and deleted with its tables afterwards. It is the script's
//! `@cdm_database_schema` and its temp emulation schema, so its emulated temp tables
//! (`<dataset>.<session id>…`) live there too.
//!
//! **Statements.** Each statement is one `jobs.query` call; the result is the last one that
//! returns rows. SqlRender's comments for indexes and `UPDATE STATISTICS` are left out (see
//! `common::exec::prepare_statements`).
//!
//! **Cells.** `jobs.query` returns every cell as a string (`null` for NULL): integers in
//! decimal, dates `YYYY-MM-DD`.
//!
//! `datediff_month_boundary` and `datediff_time_units` stay ignored, for SqlRender's
//! `DATEDIFF` on BigQuery: its month rule counts whole months elapsed where SQL Server counts
//! the boundaries crossed, and the time-unit abbreviations (`hh`, `mi`, `s`, …) are kept as
//! written, so they fail. [`deliberate_differences`] runs SqlRender's output and ours where
//! they differ on purpose.
//!
//! The emulator is not BigQuery: it runs ZetaSQL's analyzer over SQLite. A script that fails
//! only because of the emulator stays ignored with a reason starting `emulator:`; the
//! translation is not changed for it.

mod common;
use common::exec::{assert_result, load_script, prepare_statements};
use serde_json::{json, Value};
use sqlrender_core::{generate_session_id, translate, TargetDialect, TranslateOptions};

/// The emulator's project (its `--project`).
const PROJECT: &str = "test";

fn base_url() -> String {
    let url = std::env::var("BIGQUERY_EMULATOR_URL")
        .expect("BIGQUERY_EMULATOR_URL must name the emulator's endpoint (http://host:9050)");
    format!(
        "{}/bigquery/v2/projects/{PROJECT}",
        url.trim_end_matches('/')
    )
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into()
}

/// Sends `body` (JSON, if any) to `path` under the project; the response's status and JSON.
fn call(method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let url = format!("{}{path}", base_url());
    let agent = agent();
    let result = match (method, body) {
        ("POST", Some(b)) => agent
            .post(&url)
            .header("Content-Type", "application/json")
            .send(b.to_string()),
        ("DELETE", None) => agent.delete(&url).call(),
        _ => unreachable!("{method}"),
    };
    let mut resp = result.unwrap_or_else(|e| panic!("{method} {url}: {e}"));
    let status = resp.status().as_u16();
    let text = resp
        .body_mut()
        .read_to_string()
        .unwrap_or_else(|e| panic!("{method} {url}: read body: {e}"));
    let json = serde_json::from_str(&text).unwrap_or(Value::String(text));
    (status, json)
}

/// Runs one statement in `dataset`: `Ok(Some(rows))` (header first) when it returns a result
/// set, `Ok(None)` when it returns none, `Err` with the emulator's message when it fails.
fn query(dataset: &str, sql: &str) -> Result<Option<Vec<Vec<Option<String>>>>, String> {
    let body = json!({
        "query": sql,
        "useLegacySql": false,
        "defaultDataset": { "projectId": PROJECT, "datasetId": dataset },
    });
    let (status, resp) = call("POST", "/queries", Some(body));
    if status != 200 || resp.get("error").is_some() {
        return Err(format!("HTTP {status}: {resp}"));
    }
    let Some(fields) = resp.pointer("/schema/fields").and_then(Value::as_array) else {
        return Ok(None);
    };
    if fields.is_empty() {
        return Ok(None);
    }
    let mut rows = vec![fields
        .iter()
        .map(|f| f["name"].as_str().map(str::to_string))
        .collect::<Vec<_>>()];
    for row in resp["rows"].as_array().into_iter().flatten() {
        rows.push(
            row["f"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|c| match &c["v"] {
                    Value::Null => None,
                    Value::String(s) => Some(s.clone()),
                    other => Some(other.to_string()),
                })
                .collect(),
        );
    }
    Ok(Some(rows))
}

/// A dataset of its own, deleted (with its tables) when dropped.
struct Dataset(String);

impl Dataset {
    fn create(name: &str) -> Self {
        let body = json!({ "datasetReference": { "projectId": PROJECT, "datasetId": name } });
        let (status, resp) = call("POST", "/datasets", Some(body));
        assert_eq!(status, 200, "create dataset {name}: {resp}");
        Dataset(name.to_string())
    }
}

impl Drop for Dataset {
    fn drop(&mut self) {
        let (status, resp) = call(
            "DELETE",
            &format!("/datasets/{}?deleteContents=true", self.0),
            None,
        );
        if !(200..300).contains(&status) && !std::thread::panicking() {
            panic!("delete dataset {}: HTTP {status}: {resp}", self.0);
        }
    }
}

fn run(name: &str) {
    let session = generate_session_id();
    let dataset = Dataset::create(&format!("sqlrender_{name}_{session}"));
    let opts = TranslateOptions::new()
        .with_temp_emulation_schema(dataset.0.clone())
        .with_session_id(session);
    let script = load_script(name);
    let stmts = prepare_statements(&script, TargetDialect::BigQuery, &dataset.0, &opts);
    let mut actual = Vec::new();
    for s in &stmts {
        match query(&dataset.0, s) {
            Ok(Some(rows)) => actual = rows,
            Ok(None) => {}
            Err(e) => panic!("{name} on bigquery: {e}\nstatement: {s}"),
        }
    }
    assert_result(&script, "bigquery", actual);
}

macro_rules! exec_tests {
    ($($name:ident),*) => {$(
        #[test]
        #[ignore = "needs BIGQUERY_EMULATOR_URL; run with --include-ignored"]
        fn $name() { run(stringify!($name)); }
    )*};
}

exec_tests!(
    obs_periods,
    concept_labels,
    visit_windows,
    drug_totals,
    dateadd_month_end
);

#[test]
#[ignore = "DATEDIFF(month): SqlRender's rule counts whole months elapsed (SqlRender parity) vs \
            SQL Server boundary counting: 2012-01-31 to 2012-02-01 is 0, not 1"]
fn datediff_month_boundary() {
    run("datediff_month_boundary");
}

#[test]
#[ignore = "DATEDIFF(hh|mi|s|n|ss): kept as written (SqlRender parity), BigQuery has no DATEDIFF"]
fn datediff_time_units() {
    run("datediff_time_units");
}

/// Runs `sql` (statements split by `split_sql`) in `dataset`; the last result set's rows
/// without the header, or the first error.
fn rows(dataset: &str, sql: &str) -> Result<Vec<Vec<Option<String>>>, String> {
    let mut last = Vec::new();
    for s in sqlrender_core::split::split_sql(sql) {
        let s = s.trim().trim_end_matches(';').trim();
        if s.is_empty() || s.starts_with("--") {
            continue;
        }
        if let Some(r) = query(dataset, s)? {
            last = r.into_iter().skip(1).collect();
        }
    }
    Ok(last)
}

/// The deliberate differences from SqlRender's bigquery output (`known_failures.toml`,
/// `transforms::bigquery`): SqlRender's recorded output fails or gives a wrong result, ours
/// gives SQL Server's.
#[test]
#[ignore = "needs BIGQUERY_EMULATOR_URL; run with --include-ignored"]
fn deliberate_differences() {
    let session = generate_session_id();
    let dataset = Dataset::create(&format!("sqlrender_deliberate_{session}"));
    let ds = dataset.0.as_str();
    let opts = TranslateOptions::new()
        .with_temp_emulation_schema(ds)
        .with_session_id(session);
    let ours = |sql: &str| translate(sql, TargetDialect::BigQuery, &opts).unwrap();
    let s = |v: &str| Some(v.to_string());
    for setup in [
        "CREATE TABLE cte (column1 INT64, column2 INT64)",
        "INSERT INTO cte VALUES (1, 2), (1, 2), (3, 4)",
        "CREATE TABLE subgroups (subgroup_id INT64, age_low INT64, age_high INT64, gender_name STRING)",
        "INSERT INTO subgroups VALUES (1, 5, 9, 'F')",
        "CREATE TABLE pairs (a STRING, b STRING)",
        "INSERT INTO pairs VALUES ('ab', 'c'), ('a', 'bc')",
    ] {
        query(ds, setup).unwrap_or_else(|e| panic!("{setup}: {e}"));
    }

    // test-translate-bigquery:7, an unterminated `SELECT … INTO`.
    let sql =
        "with cte2 (column1, column2) as (select distinct c1.column1, c1.column2 from cte c1) \
               select column1, column2 into cte2 from cte2";
    let sqlrender = "with cte2   as (select distinct c1.column1 as column1,c1.column2  as column2 \
                     from cte c1) select column1, column2 into cte2 from cte2";
    assert!(rows(ds, sqlrender).is_err());
    rows(ds, &ours(sql)).unwrap();
    assert_eq!(
        rows(ds, "SELECT column1, column2 FROM cte2 ORDER BY 1").unwrap(),
        vec![vec![s("1"), s("2")], vec![s("3"), s("4")]]
    );

    // test-translate-bigquery:72, a chain of `+`.
    let sql = "SELECT subgroup_id, 'Persons aged ' + cast(age_low as varchar) + ' to ' + \
               cast(age_high as varchar) + ' with gender = ' + gender_name FROM subgroups;";
    let sqlrender = "select subgroup_id, CONCAT('Persons aged ', CAST(age_low  AS STRING), \
                     CONCAT('to ', cast(age_high as STRING)), 'with gender = ', gender_name ) \
                     FROM subgroups;";
    let label = |r: Vec<Vec<Option<String>>>| r[0][1].clone().unwrap();
    assert_eq!(
        label(rows(ds, sqlrender).unwrap()),
        "Persons aged 5to 9with gender = F"
    );
    assert_eq!(
        label(rows(ds, &ours(sql)).unwrap()),
        "Persons aged 5 to 9 with gender = F"
    );

    // A bare `GROUP BY` column inside a select-list expression: SqlRender writes `GROUP BY 1, 1`.
    let sql = "SELECT CONCAT(a, b) AS ab, COUNT(*) AS n FROM pairs GROUP BY a, b;";
    let sqlrender = "select concat(a, b) as ab, count(*) as n from pairs group by 1, 1;";
    assert_eq!(rows(ds, sqlrender).unwrap(), vec![vec![s("abc"), s("2")]]);
    assert_eq!(
        rows(ds, &ours(sql)).unwrap(),
        vec![vec![s("abc"), s("1")], vec![s("abc"), s("1")]]
    );

    // A global temp table with a temp emulation schema: SqlRender writes
    // `<schema>.<session><schema>.<session>g`, a three-part name.
    let sqlrender = format!("CREATE TABLE {ds}.abcd{ds}.abcdg (a INT64)");
    assert!(rows(ds, &sqlrender).is_err());
    rows(
        ds,
        &ours("CREATE TABLE ##g (a INT); INSERT INTO ##g VALUES (1);"),
    )
    .unwrap();
    assert_eq!(
        rows(ds, &ours("SELECT a FROM ##g;")).unwrap(),
        vec![vec![s("1")]]
    );

    // `NVARCHAR(n)` and `TEXT` are `STRING`; SqlRender keeps them.
    assert!(rows(ds, "create table nv (a nvarchar(10))").is_err());
    rows(
        ds,
        &ours("CREATE TABLE nv (a NVARCHAR(10), b TEXT); INSERT INTO nv VALUES ('x', 'y');"),
    )
    .unwrap();
    assert_eq!(
        rows(ds, &ours("SELECT a, b FROM nv;")).unwrap(),
        vec![vec![s("x"), s("y")]]
    );

    // A backslash in a literal without a quote: BigQuery reads `\` as an escape, so it is
    // doubled; SqlRender doubles it only in a literal holding a quote.
    assert_eq!(
        rows(ds, &ours("SELECT 'a\\b' AS v, LEN('a\\b') AS n;")).unwrap(),
        vec![vec![s("a\\b"), s("3")]]
    );
    assert_eq!(
        rows(ds, "select length('a\\bc') as n").unwrap(),
        vec![vec![s("3")]]
    );

    // A clustered index, which SqlRender keeps.
    assert!(rows(ds, "create clustered index i on cte (column1)").is_err());
    assert_eq!(
        ours("CREATE CLUSTERED INDEX i ON cte (column1);"),
        "-- bigquery does not support indexes;"
    );
}
