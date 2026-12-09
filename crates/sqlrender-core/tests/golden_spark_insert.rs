//! `spark_handle_insert` and `spark_insert_targets` against SqlRender 1.20.0's
//! `BigQuerySparkTranslate.sparkHandleInsert`, recorded by `tools/record_spark_insert.java` in
//! `fixtures/sqlrender/spark_insert.json`.
//!
//! Ours writes the rewritten statements with polyglot's Spark generator and SqlRender pastes
//! text, so the outputs are compared ignoring case and white space ([`same`]). Cases whose output differs beyond that are listed in
//! `fixtures/sqlrender/known_failures.toml` (`[spark_insert]`) with the reason and our exact
//! output (`ours`), which must match.

mod common;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Fixture {
    tables: BTreeMap<String, Vec<String>>,
    spark_insert: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    id: String,
    sql: String,
    /// The tables SqlRender ran `show columns in <t>` for, in order.
    lookups: Vec<String>,
    expected: Option<String>,
}

fn fixture() -> Fixture {
    let path = common::fixtures_dir().join("sqlrender/spark_insert.json");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {path:?}: {e}"))
}

fn known() -> toml::Table {
    let path = common::fixtures_dir().join("sqlrender/known_failures.toml");
    let table: toml::Table = std::fs::read_to_string(&path).unwrap().parse().unwrap();
    match table.get("spark_insert") {
        Some(toml::Value::Table(t)) => t.clone(),
        _ => toml::Table::new(),
    }
}

/// Equal ignoring case and white space: every white space character read as a space, then
/// SqlRender's rules ([`common::ignore_spaces`]).
fn same(a: &str, b: &str) -> bool {
    let norm = |s: &str| -> String {
        s.chars()
            .map(|c| if c.is_whitespace() { ' ' } else { c })
            .collect::<String>()
            .to_lowercase()
    };
    common::ignore_spaces(&norm(a), &norm(b))
}

/// The recording's fake `show columns`: the table name matched ignoring case and surrounding
/// white space (as Spark does), the columns lower-cased (as SqlRender and the Java binding
/// read them).
fn lookup<'a>(
    tables: &'a BTreeMap<String, Vec<String>>,
) -> impl Fn(&str) -> Option<Vec<String>> + 'a {
    move |t: &str| {
        tables
            .get(&t.trim().to_lowercase())
            .map(|cols| cols.iter().map(|c| c.to_lowercase()).collect())
    }
}

#[test]
fn golden_spark_insert() {
    let fx = fixture();
    assert!(fx.spark_insert.len() >= 30);
    let known = known();
    let columns = lookup(&fx.tables);
    let mut results = Vec::new();
    let mut report = Vec::new();
    for c in &fx.spark_insert {
        let expected = c
            .expected
            .as_deref()
            .expect("SqlRender succeeded on every case");
        let ours = sqlrender_core::spark_handle_insert(&c.sql, &columns)
            .unwrap_or_else(|e| panic!("{}: {e}", c.id));
        let ok = same(&ours, expected);
        if !ok {
            report.push(format!(
                "{}:\n  sqlrender: {expected:?}\n  ours:      {ours:?}",
                c.id
            ));
        }
        if let Some(entry) = known.get(&c.id) {
            let listed = entry.get("ours").and_then(|o| o.as_str());
            assert_eq!(
                listed,
                Some(ours.as_str()),
                "{}: `ours` in known_failures.toml",
                c.id
            );
            let reason = entry.get("reason").and_then(|r| r.as_str()).unwrap_or("");
            assert!(
                reason.starts_with("accepted difference:"),
                "{}: reason must be an accepted difference: {reason}",
                c.id
            );
        }
        results.push((c.id.clone(), ok));
    }
    if !report.is_empty() {
        eprintln!("{}", report.join("\n"));
    }
    common::ratchet(
        "spark_insert",
        &results,
        &common::fixtures_dir().join("sqlrender/known_failures.toml"),
    );
}

/// The targets are the tables SqlRender looked up, in order, without the white space
/// SqlRender's pattern leaves around them.
#[test]
fn targets_are_the_tables_sqlrender_looks_up() {
    let fx = fixture();
    let mut failures = Vec::new();
    for c in &fx.spark_insert {
        let ours = sqlrender_core::spark_insert_targets(&c.sql).unwrap();
        let theirs: Vec<String> = c.lookups.iter().map(|t| t.trim().to_string()).collect();
        if ours != theirs {
            failures.push(format!("{}: SqlRender {theirs:?}, ours {ours:?}", c.id));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A statement whose lookup fails comes back as written, whatever else the SQL holds.
#[test]
fn failed_lookups_leave_every_statement_as_written() {
    let fx = fixture();
    for c in &fx.spark_insert {
        let ours = sqlrender_core::spark_handle_insert(&c.sql, &|_| None).unwrap();
        let parts: Vec<String> = sqlrender_core::split_sql(&c.sql)
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let mut joined = parts.join(";\n");
        if parts.len() > 1 || c.sql.trim().ends_with(';') {
            joined.push(';');
        }
        assert_eq!(ours, joined, "{}", c.id);
    }
}

/// The rewrite changes only what it must: translated OHDSI SQL, rewritten for a table whose
/// columns are exactly the insert's, keeps its query and values as the translator wrote them
/// (up to case and white space).
#[test]
fn translated_sql_survives_the_rewrite() {
    let opts = sqlrender_core::TranslateOptions::new()
        .with_temp_emulation_schema("scratch")
        .with_session_id("abcdefgh");
    let inputs = [
        "INSERT INTO results.cohort (cohort_definition_id, subject_id, cohort_start_date, cohort_end_date) \
         SELECT 1, person_id, start_date, DATEADD(day, 30, end_date) FROM #final_cohort CO;",
        "INSERT INTO results.cohort_inclusion_result (cohort_definition_id, inclusion_rule_mask, person_count, mode_id) \
         SELECT 12 as cohort_definition_id, inclusion_rule_mask, COUNT_BIG(*) as person_count, 0 as mode_id \
         FROM #inclusion_rules GROUP BY inclusion_rule_mask;",
        "INSERT INTO #Codesets (codeset_id, concept_id) SELECT 0 as codeset_id, c.concept_id FROM \
         (select distinct I.concept_id FROM (select concept_id from cdm.CONCEPT where concept_id in (201826) \
         UNION select c.descendant_concept_id from cdm.concept_ancestor c join cdm.CONCEPT ca \
         on c.ancestor_concept_id = ca.concept_id and ca.concept_id in (201826) and c.invalid_reason is null) I) C;",
        "INSERT INTO #inclusion_events (inclusion_rule_id, person_id, event_id) \
         SELECT 0 as inclusion_rule_id, person_id, event_id FROM (SELECT pe.person_id, pe.event_id \
         FROM #qualified_events pe WHERE DATEFROMPARTS(2020, 1, 1) <= pe.start_date \
         AND pe.op_end_date >= DATEADD(day, 365, pe.start_date)) Q;",
        "INSERT INTO #strategy_ends (event_id, end_date) SELECT event_id, \
         CASE WHEN DATEDIFF(day, start_date, end_date) > 30 THEN end_date ELSE NULL END, \
         ROW_NUMBER() OVER (PARTITION BY person_id ORDER BY start_date DESC) AS rn, \
         CAST(person_id AS VARCHAR) + '-' + CAST(event_id AS VARCHAR) AS label \
         FROM #included_events WHERE ISNULL(end_date, start_date) IS NOT NULL;",
        "INSERT INTO results.cohort_censor_stats (cohort_definition_id, lost_count) VALUES (1, CAST(0 AS BIGINT));",
        "INSERT INTO results.feas_study_result (study_id, rule_name) VALUES (3, 'a ''quoted'' name');",
    ];
    let mut failures = Vec::new();
    for input in inputs {
        let spark =
            sqlrender_core::translate(input, sqlrender_core::TargetDialect::Spark, &opts).unwrap();
        for stmt in sqlrender_core::split_sql(&spark) {
            let stmt = stmt.trim();
            if !stmt.to_ascii_uppercase().starts_with("INSERT INTO") {
                continue;
            }
            let Some(expected) = expected_identity_rewrite(stmt) else {
                failures.push(format!("not understood by the test: {stmt}"));
                continue;
            };
            let targets = sqlrender_core::spark_insert_targets(stmt).unwrap();
            assert_eq!(targets.len(), 1, "{stmt}");
            let columns = identity_columns(stmt);
            let ours =
                sqlrender_core::spark_handle_insert(stmt, &|_| Some(columns.clone())).unwrap();
            // polyglot reads Spark's `'\047'` (SqlRender's escaped quote) as `'` and writes it
            // back as `'\''`: the same string in Spark.
            let expected = expected.replace("'\\047'", "'\\''");
            if !same(&ours, &expected) {
                failures.push(format!("{stmt}\n  expected {expected}\n  ours     {ours}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `INSERT INTO <target> (<columns>) <rest>` split at the column list's parentheses.
fn split_insert(stmt: &str) -> Option<(&str, &str, &str)> {
    let open = stmt.find('(')?;
    let close = open + stmt[open..].find(')')?;
    let target = stmt["INSERT INTO".len()..open].trim();
    Some((target, &stmt[open + 1..close], stmt[close + 1..].trim()))
}

fn identity_columns(stmt: &str) -> Vec<String> {
    let (_, cols, _) = split_insert(stmt).unwrap();
    cols.split(',').map(|c| c.trim().to_lowercase()).collect()
}

/// What the rewrite gives for a table whose columns are the insert's own, in the same order.
fn expected_identity_rewrite(stmt: &str) -> Option<String> {
    let (target, cols, rest) = split_insert(stmt)?;
    let rest = rest.trim_end_matches(';');
    let head = rest.get(..6)?;
    if head.eq_ignore_ascii_case("VALUES") {
        Some(format!("INSERT INTO {target} {rest}"))
    } else {
        Some(format!(
            "WITH cte_wrapper ({cols}) AS ({rest}) INSERT INTO {target} SELECT {cols} FROM cte_wrapper"
        ))
    }
}
