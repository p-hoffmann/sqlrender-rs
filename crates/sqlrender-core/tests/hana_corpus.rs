//! Every HANA statement captured from D2E's query-gen-svc (fixtures/hana/corpus.jsonl) must parse
//! with polyglot's HANA dialect.
use serde::Deserialize;
use sqlrender_core::{translate_from, ParamStyle, ParamType, TranslateError, TranslateOptions};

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

/// The options D2E translates a corpus statement with: its schemas and its parameter types.
fn options(params: &[String]) -> TranslateOptions {
    let types = params.iter().map(|p| match p.as_str() {
        "num" | "integer" => ParamType::Number,
        "time" => ParamType::Date,
        _ => ParamType::Text,
    });
    TranslateOptions::new()
        .with_schema_placeholder("SCHEMA", "cdm")
        .with_schema_placeholder("SCHEMA_DIRECT_CONN", "cdm")
        .with_schema_placeholder("VOCAB_SCHEMA", "vocab")
        .with_schema_placeholder("RESULT_SCHEMA", "results")
        .with_param_style(ParamStyle::Dollar)
        .with_param_types(types)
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

/// Read through `translate_from`, so placeholders and parameters are protected as the
/// translator does it. A construct without a translation yet is not a parse failure.
#[test]
fn corpus_parses_as_hana() {
    let rows = load();
    let mut failed = Vec::new();
    for r in &rows {
        let got = translate_from(&r.sql, "hana", "duckdb", &options(&r.params));
        if let Err(e @ TranslateError::Parse { .. }) = got {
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
