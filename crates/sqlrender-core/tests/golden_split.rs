mod common;
use serde::Deserialize;
use sqlrender_core::split::split_sql;

#[derive(Deserialize)]
struct Case {
    id: String,
    sql: String,
    expected: Vec<String>,
    #[allow(dead_code)]
    expected_error: Option<String>,
}

#[test]
fn golden_split() {
    let fx = common::load::<Case>("sqlrender/split.json");
    assert!(!fx.cases.is_empty());
    let mut failures = Vec::new();
    for c in &fx.cases {
        let got = split_sql(&c.sql);
        if got != c.expected {
            failures.push(format!("{}: expected {:?}, got {got:?}", c.id, c.expected));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn split_keeps_semicolon_in_string() {
    let parts = split_sql("SELECT ';#x' FROM t; SELECT 2");
    assert_eq!(parts.len(), 2);
    assert!(parts[0].contains("';#x'"));
}
