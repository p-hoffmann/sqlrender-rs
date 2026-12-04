//! Replays python sqlglot's own tsql-sourced dialect test pairs (fixtures/sqlglot) against
//! `transpile`. Env: `SQLGLOT_VECTORS` overrides the fixture path, `SQLGLOT_REPORT_ONLY=1`
//! disables the ratchet panic, `SQLGLOT_SUMMARY` also writes the table (markdown) to a file.
mod common;
use serde::Deserialize;
use sqlrender_core::{transpile, TranslateError};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Deserialize)]
struct Vectors {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    id: String,
    src: String,
    dst: Option<String>,
    sql: String,
    expected: String,
    pretty: bool,
}

/// sqlglot dialect names whose failures are ratcheted; everything else is report-only.
const BLOCKING: [&str; 11] = [
    "postgres",
    "duckdb",
    "oracle",
    "bigquery",
    "spark",
    "databricks",
    "sqlite",
    "redshift",
    "hive",
    "snowflake",
    "tsql",
];

/// sqlglot dialects polyglot knows by name but this crate does not compile in.
const NOT_COMPILED: [&str; 8] = [
    "mysql",
    "clickhouse",
    "exasol",
    "presto",
    "trino",
    "teradata",
    "singlestore",
    "starrocks",
];

/// Short got-vs-expected hint: the differing middle of the two strings, or the start of the
/// engine's own error message (without the fixed `parse error in statement N:` /
/// `engine error:` wrapper, which every error shares).
fn hint(result: &Result<Vec<String>, TranslateError>, expected: &str) -> String {
    let clip_to = |s: &str, n: usize| -> String {
        let s: String = s.chars().take(n).collect();
        s.replace('\n', " ")
    };
    let clip = |s: &str| clip_to(s, 35);
    match result {
        Err(e) => {
            let message = match e {
                TranslateError::Parse { message, .. } => message.clone(),
                TranslateError::Engine(message) => message.clone(),
                other => other.to_string(),
            };
            format!("error: {}", clip_to(&message, 80))
        }
        Ok(v) if v.len() != 1 => format!("{} statements, want 1", v.len()),
        Ok(v) => {
            let (got, want): (Vec<char>, Vec<char>) =
                (v[0].chars().collect(), expected.chars().collect());
            let pre = got.iter().zip(&want).take_while(|(a, b)| a == b).count();
            let suf = got[pre..]
                .iter()
                .rev()
                .zip(want[pre..].iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            let mid = |x: &[char]| clip(&x[pre..x.len() - suf].iter().collect::<String>());
            format!("got `{}` want `{}`", mid(&got), mid(&want))
        }
    }
}

#[derive(Default)]
struct Stats {
    cases: usize,
    pass: usize,
    fail: usize,
    error: usize,
}

#[test]
fn sqlglot_tsql_pairs() {
    let path = std::env::var("SQLGLOT_VECTORS")
        .map(PathBuf::from)
        .unwrap_or_else(|_| common::fixtures_dir().join("sqlglot/tsql_vectors.json"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
    let vectors: Vectors = serde_json::from_str(&text).unwrap();

    let mut stats: BTreeMap<String, Stats> = BTreeMap::new();
    let mut blocking = Vec::new();
    let mut keyed = Vec::new();
    let mut hints: BTreeMap<String, String> = BTreeMap::new();
    for c in vectors.cases.iter().filter(|c| !c.pretty) {
        assert_eq!(c.src, "tsql", "{}", c.id);
        let dst = c
            .dst
            .as_deref()
            .filter(|d| !d.is_empty())
            .unwrap_or("generic");
        let result = transpile(&c.sql, "tsql", dst);
        let ok = matches!(&result, Ok(v) if v.len() == 1 && v[0] == c.expected);
        let st = stats.entry(dst.to_string()).or_default();
        st.cases += 1;
        match (&result, ok) {
            (_, true) => st.pass += 1,
            (Err(_), _) => st.error += 1,
            _ => st.fail += 1,
        }
        if BLOCKING.contains(&dst) {
            blocking.push((c.id.clone(), ok));
            keyed.push(serde_json::json!({"id": c.id, "ok": ok, "key": format!("{dst}\u{1f}{}\u{1f}{}", c.sql, c.expected)}));
            if !ok {
                hints.insert(c.id.clone(), hint(&result, &c.expected));
            }
        }
    }

    let mut table =
        String::from("| dst | scope | cases | pass | fail | error |\n|---|---|---|---|---|---|\n");
    for (dst, s) in &stats {
        let scope = if BLOCKING.contains(&dst.as_str()) {
            "blocking"
        } else if NOT_COMPILED.contains(&dst.as_str()) {
            "report-only (dialect not compiled)"
        } else {
            "report-only"
        };
        table.push_str(&format!(
            "| {dst} | {scope} | {} | {} | {} | {} |\n",
            s.cases, s.pass, s.fail, s.error
        ));
    }
    let (b_pass, b_all) = (
        blocking.iter().filter(|(_, ok)| *ok).count(),
        blocking.len(),
    );
    table.push_str(&format!("\nBlocking scope: {b_pass}/{b_all} pass\n"));
    println!("{table}");
    if let Ok(p) = std::env::var("SQLGLOT_SUMMARY") {
        std::fs::write(&p, &table).unwrap_or_else(|e| panic!("write {p}: {e}"));
    }
    if let Ok(p) = std::env::var("SQLGLOT_RESULTS") {
        // Blocking-scope results as JSON, keyed by (dst, sql, expected) so runs against
        // different recordings can be compared even when positional ids shift.
        std::fs::write(&p, serde_json::to_string(&keyed).unwrap())
            .unwrap_or_else(|e| panic!("write {p}: {e}"));
    }
    if let Ok(p) = std::env::var("SQLGLOT_SEED") {
        // Maintenance: regenerate the known-failure list from this run.
        let mut entries = toml::Table::new();
        for (id, h) in &hints {
            let mut e = toml::Table::new();
            e.insert(
                "reason".into(),
                format!("polyglot divergence at seed (v30.27.0): {h}").into(),
            );
            entries.insert(id.clone(), e.into());
        }
        let mut root = toml::Table::new();
        root.insert("sqlglot".into(), entries.into());
        std::fs::write(&p, toml::to_string(&root).unwrap()).unwrap();
        return;
    }
    if std::env::var("SQLGLOT_REPORT_ONLY").is_ok_and(|v| v == "1") {
        return;
    }
    let known = common::fixtures_dir().join("sqlglot/known_failures.toml");
    common::ratchet("sqlglot", &blocking, &known);
}
