//! Every HANA statement captured from D2E's query-gen-svc (fixtures/hana/corpus.jsonl) must parse
//! with polyglot's HANA dialect, and the number that translates must not drop.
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

/// Whether HANA itself ran the statement: its `expected_rows` status (Task 6b) is `ok`.
fn hana_accepts(id: &str) -> bool {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../fixtures/hana/expected_rows/{id}.json"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
    let expected: serde_json::Value =
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {path:?}: {e}"));
    match expected["status"].as_str() {
        Some("ok") => true,
        Some("error") => false,
        other => panic!("{id}: unexpected status {other:?}"),
    }
}

/// Statements HANA runs that translate to both PostgreSQL and DuckDB. Raise it when a construct
/// gains a mapping; the failure message lists the first error of every statement that does not.
const HANA_OK_TRANSLATED: usize = 726;

#[test]
fn corpus_translation_count() {
    let rows = load();
    let (mut translated, mut hana_ok, mut hana_ok_translated) = (0, 0, 0);
    let mut by_error = std::collections::BTreeMap::<String, Vec<String>>::new();
    for r in &rows {
        let ok = hana_accepts(&r.id);
        hana_ok += usize::from(ok);
        let options = options(&r.params)
            .with_upsert_key("ConfigDbModels_UserDefaultConfig", ["User", "ConfigType"]);
        let errors: Vec<String> = ["postgresql", "duckdb"]
            .into_iter()
            .filter_map(|target| {
                let e = translate_from(&r.sql, "hana", target, &options).err()?;
                Some(format!("{target}: {}", error_class(&e.to_string())))
            })
            .collect();
        if errors.is_empty() {
            translated += 1;
            hana_ok_translated += usize::from(ok);
        } else {
            let id = if ok {
                r.id.clone()
            } else {
                format!("{}(HANA error)", r.id)
            };
            by_error.entry(errors.join(" | ")).or_default().push(id);
        }
    }
    let mut breakdown: Vec<_> = by_error.into_iter().collect();
    breakdown.sort_by_key(|(_, ids)| std::cmp::Reverse(ids.len()));
    assert_eq!(
        hana_ok_translated,
        HANA_OK_TRANSLATED,
        "{hana_ok_translated} of the {hana_ok} statements HANA runs translate to both targets \
         ({translated} of all {}); first error per statement:\n{}",
        rows.len(),
        breakdown
            .iter()
            .map(|(e, ids)| format!("{:5}  {e}\n       {}", ids.len(), ids.join(" ")))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// An error message without quoted text, so no statement content reaches the output.
fn error_class(message: &str) -> String {
    let mut out = String::new();
    let mut quote = None;
    for c in message.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '\'' || c == '"' || c == '`' => {
                quote = Some(c);
                out.push_str("<…>");
            }
            None => out.push(c),
        }
    }
    out.chars().take(120).collect()
}
