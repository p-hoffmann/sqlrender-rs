//! Every HANA statement captured from D2E's query-gen-svc (fixtures/hana/corpus.jsonl) must parse
//! with polyglot's HANA dialect.
use polyglot_sql::DialectType;
use serde::Deserialize;

#[derive(Deserialize)]
struct Row {
    id: String,
    source: String,
    sql: String,
    params: Vec<String>,
    legacy_postgresql: String,
    legacy_duckdb: String,
}

fn load() -> Vec<Row> {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/hana/corpus.jsonl");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("parse corpus row: {e}\n{l}")))
        .collect()
}

/// The schema placeholders are not SQL; stand-in names keep the statement parseable until the
/// translator protects them itself.
fn with_schema_names(sql: &str) -> String {
    sql.replace("$$SCHEMA_DIRECT_CONN$$", "CDM")
        .replace("$$SCHEMA$$", "CDM")
        .replace("$$VOCAB_SCHEMA$$", "VOCAB")
        .replace("$$RESULT_SCHEMA$$", "RESULTS")
}

#[test]
fn corpus_is_well_formed() {
    let rows = load();
    assert!(rows.len() >= 150, "corpus has {} statements", rows.len());
    let mut ids = std::collections::HashSet::new();
    for r in &rows {
        assert!(ids.insert(r.id.clone()), "duplicate id {}", r.id);
        assert!(
            !r.source.is_empty() && !r.sql.trim().is_empty(),
            "{}: empty field",
            r.id
        );
        let marks = r.sql.matches('?').count();
        assert!(
            r.params.len() <= marks,
            "{}: {} param types for {} markers",
            r.id,
            r.params.len(),
            marks
        );
        assert!(
            !r.legacy_postgresql.is_empty() && !r.legacy_duckdb.is_empty(),
            "{}",
            r.id
        );
    }
}

#[test]
fn corpus_parses_as_hana() {
    let rows = load();
    let mut failed = Vec::new();
    for r in &rows {
        if let Err(e) = polyglot_sql::parse(&with_schema_names(&r.sql), DialectType::HANA) {
            failed.push(format!("{} [{}]: {e}", r.id, r.source));
        }
    }
    assert!(
        failed.is_empty(),
        "{} of {} statements do not parse as HANA:\n{}",
        failed.len(),
        rows.len(),
        failed.join("\n")
    );
}
