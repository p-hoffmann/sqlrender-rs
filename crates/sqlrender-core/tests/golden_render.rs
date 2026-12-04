mod common;
use serde::Deserialize;
use sqlrender_core::render::render;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Case {
    id: String,
    sql: String,
    params: BTreeMap<String, String>,
    #[allow(dead_code)]
    warn_on_missing: bool,
    expected: Option<String>,
    expected_error: Option<String>,
}

#[test]
fn golden_render() {
    let fx = common::load::<Case>("sqlrender/render.json");
    assert!(!fx.cases.is_empty());
    let mut failures = Vec::new();
    for c in &fx.cases {
        let params: Vec<(&str, &str)> = c
            .params
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let got = render(&c.sql, &params);
        match (&c.expected, &c.expected_error) {
            (Some(exp), _) => match got {
                Ok(s) if &s == exp => {}
                other => failures.push(format!("{}: expected {exp:?}, got {other:?}", c.id)),
            },
            (None, Some(err)) => {
                let msg = err
                    .strip_prefix("java.lang.RuntimeException: ")
                    .unwrap_or(err);
                match got {
                    Err(e) if e.to_string().contains(msg) => {}
                    other => {
                        failures.push(format!("{}: expected error {msg:?}, got {other:?}", c.id))
                    }
                }
            }
            (None, None) => {
                failures.push(format!("{}: fixture has neither expected nor error", c.id))
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn render_check_reports_unused_parameter() {
    let w = sqlrender_core::render::render_check("SELECT @a", &[("a", "1"), ("zz", "2")]);
    assert_eq!(w, vec!["Parameter 'zz' not found in SQL".to_string()]);
}
