//! The HANA statement corpus (fixtures/hana/corpus.jsonl), what HANA Express returned for each
//! statement (fixtures/hana/expected_rows), and the options D2E translates a statement with.

use serde::Deserialize;
use sqlrender_core::{translate_from, ParamStyle, ParamType, TranslateError, TranslateOptions};
use std::path::PathBuf;

#[derive(Deserialize)]
pub struct Row {
    pub id: String,
    pub source: String,
    pub sql: String,
    pub params: Vec<String>,
    pub legacy_postgresql: String,
    pub legacy_duckdb: String,
}

pub fn hana_dir() -> PathBuf {
    super::fixtures_dir().join("hana")
}

pub fn load() -> Vec<Row> {
    let path = hana_dir().join("corpus.jsonl");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("parse corpus row: {e}\n{l}")))
        .collect()
}

/// The options D2E translates a corpus statement with: its schemas, its parameter types and
/// the key of the one UPSERT target.
pub fn options(params: &[String]) -> TranslateOptions {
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

/// [`options`] with the key D2E's FFHConfig UPSERT target has.
pub fn options_with_keys(params: &[String]) -> TranslateOptions {
    options(params).with_upsert_key("ConfigDbModels_UserDefaultConfig", ["User", "ConfigType"])
}

/// `expected_rows/<id>.json`: HANA's result for the statement.
pub fn expected(id: &str) -> serde_json::Value {
    let path = hana_dir().join(format!("expected_rows/{id}.json"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {path:?}: {e}"))
}

/// Whether HANA itself ran the statement: its `expected_rows` status is `ok`.
pub fn hana_accepts(id: &str) -> bool {
    match expected(id)["status"].as_str() {
        Some("ok") => true,
        Some("error") => false,
        other => panic!("{id}: unexpected status {other:?}"),
    }
}

/// `expected_rows/_meta.json`.
pub fn meta() -> serde_json::Value {
    let path = hana_dir().join("expected_rows/_meta.json");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {path:?}: {e}"))
}

/// `row` translated from HANA for `target`, or the construct that stops it: the construct
/// named by [`TranslateError::Unsupported`], otherwise the error's class.
pub fn translate_row(row: &Row, target: &str) -> Result<String, String> {
    translate_from(&row.sql, "hana", target, &options_with_keys(&row.params)).map_err(|e| match e {
        TranslateError::Unsupported { construct, .. } => construct,
        other => format!("error: {}", error_class(&other.to_string())),
    })
}

/// An error message without quoted text, so no statement content reaches the output.
pub fn error_class(message: &str) -> String {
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

/// The HANA constructs Tasks 4 and 5 map, as they appear in a statement: a word outside
/// string literals and quoted identifiers. `CAST AS INT` stands for `AS INT`/`AS INTEGER`.
pub const CONSTRUCTS: &[&str] = &[
    "ADD_DAYS",
    "ADD_MONTHS",
    "ADD_YEARS",
    "ADD_SECONDS",
    "DAYS_BETWEEN",
    "SECONDS_BETWEEN",
    "MONTHS_BETWEEN",
    "YEARS_BETWEEN",
    "IFNULL",
    "TO_DATE",
    "TO_TIMESTAMP",
    "TO_VARCHAR",
    "TO_NVARCHAR",
    "TO_NCLOB",
    "TO_INTEGER",
    "TO_BIGINT",
    "TO_DOUBLE",
    "TO_DECIMAL",
    "YEAR",
    "MONTH",
    "DAYOFMONTH",
    "SUBSTR",
    "STRING_AGG",
    "ROUND",
    "CURRENT_DATE",
    "CURRENT_UTCTIMESTAMP",
    "CURRENT_USER",
    "TOP",
    "LIMIT",
    "DUMMY",
    "LIKE_REGEXPR",
    "CONTAINS",
    "MEDIAN",
    "NEXTVAL",
    "UPSERT",
    "CAST AS INT",
];

/// The [`CONSTRUCTS`] `sql` uses.
pub fn constructs(sql: &str) -> Vec<&'static str> {
    use polyglot_sql::{Dialect, DialectType, TokenType};
    let Ok(tokens) = Dialect::get(DialectType::HANA).tokenize(sql) else {
        return Vec::new();
    };
    let words: Vec<String> = tokens
        .iter()
        .filter(|t| {
            !matches!(
                t.token_type,
                TokenType::String | TokenType::QuotedIdentifier | TokenType::NationalString
            )
        })
        .map(|t| t.text.to_ascii_uppercase())
        .collect();
    let int_cast = words
        .windows(2)
        .any(|w| w[0] == "AS" && (w[1] == "INT" || w[1] == "INTEGER"));
    CONSTRUCTS
        .iter()
        .copied()
        .filter(|c| match *c {
            "CAST AS INT" => int_cast,
            c => words.iter().any(|w| w == c),
        })
        .collect()
}
