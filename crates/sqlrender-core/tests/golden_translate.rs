mod common;
use common::{fixtures_dir, ignore_spaces, ratchet};
use serde::Deserialize;
use sqlrender_core::{
    supported_dialects, translate, translate_single_statement, TargetDialect, TranslateOptions,
};

#[derive(Deserialize)]
struct Case {
    id: String,
    sql: String,
    dialect: String,
    temp_emulation_schema: Option<String>,
    single_statement: bool,
    expected: Option<String>,
    expected_error: Option<String>,
}

/// Runs every supported-dialect case. Set `GOLDEN_VERBOSE=1` to print each failure.
#[test]
fn golden_translate() {
    let fx = common::load::<Case>("sqlrender/translate.json");
    let verbose = std::env::var_os("GOLDEN_VERBOSE").is_some();
    let mut results = Vec::new();
    for c in &fx.cases {
        let Ok(target) = TargetDialect::from_name(&c.dialect) else {
            continue;
        };
        if !supported_dialects().contains(&target) {
            continue;
        }
        let opts = TranslateOptions {
            temp_emulation_schema: c.temp_emulation_schema.clone(),
            session_id: Some(fx.session_id.clone()),
        };
        let got = if c.single_statement {
            translate_single_statement(&c.sql, target, &opts)
        } else {
            translate(&c.sql, target, &opts)
        };
        let ok = match (&got, &c.expected, &c.expected_error) {
            (Ok(g), Some(e), _) => ignore_spaces(g, e),
            (Err(_), None, Some(_)) => true,
            _ => false,
        };
        if !ok && verbose {
            eprintln!(
                "FAIL {}\n  IN : {}\n  EXP: {:?}\n  GOT: {:?}",
                c.id, c.sql, c.expected, got
            );
        }
        results.push((c.id.clone(), ok));
    }
    assert!(!results.is_empty());
    ratchet(
        "translate",
        &results,
        &fixtures_dir().join("sqlrender/known_failures.toml"),
    );
}
