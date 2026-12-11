//! Output snapshot: every distinct input of SqlRender's fixtures (`translate.json` and
//! `patterns.json`, each with its own session id and its case's `temp_emulation_schema` and
//! single-statement setting), translated for every one of the 17 targets, compared with
//! `fixtures/snapshots/<dialect>.txt`. Errors are recorded as their message.
//!
//! The golden suites only check the cases SqlRender recorded for one dialect; this test pins
//! what every other target writes for the same input, so a change meant for one dialect that
//! moves another one's output shows up as a diff. After an intended output change, re-bless
//! with `SNAPSHOT_BLESS=1 cargo test --test snapshots` and review the diff.

mod common;
use common::fixtures_dir;
use serde::Deserialize;
use sqlrender_core::{translate, translate_single_statement, TargetDialect, TranslateOptions};
use std::collections::HashSet;

#[derive(Deserialize)]
struct Case {
    id: String,
    sql: String,
    temp_emulation_schema: Option<String>,
    #[serde(default)]
    single_statement: bool,
}

struct Input {
    id: String,
    session_id: String,
    sql: String,
    temp_emulation_schema: Option<String>,
    single_statement: bool,
}

/// The distinct inputs, in fixture order (translate first), each under its first case's id.
fn inputs() -> Vec<Input> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for file in ["sqlrender/translate.json", "sqlrender/patterns.json"] {
        let fx = common::load::<Case>(file);
        for c in fx.cases {
            let key = (
                fx.session_id.clone(),
                c.sql.clone(),
                c.temp_emulation_schema.clone(),
                c.single_statement,
            );
            if seen.insert(key) {
                out.push(Input {
                    id: c.id,
                    session_id: fx.session_id.clone(),
                    sql: c.sql,
                    temp_emulation_schema: c.temp_emulation_schema,
                    single_statement: c.single_statement,
                });
            }
        }
    }
    out
}

fn snapshot(target: TargetDialect, inputs: &[Input]) -> String {
    let mut text = String::new();
    for input in inputs {
        let mut opts = TranslateOptions::new().with_session_id(input.session_id.clone());
        opts.temp_emulation_schema = input.temp_emulation_schema.clone();
        let got = if input.single_statement {
            translate_single_statement(&input.sql, target, &opts)
        } else {
            translate(&input.sql, target, &opts)
        };
        text.push_str(&format!("=== {}", input.id));
        if let Some(schema) = &input.temp_emulation_schema {
            text.push_str(&format!(" temp_emulation_schema={schema}"));
        }
        if input.single_statement {
            text.push_str(" single_statement");
        }
        text.push('\n');
        text.push_str(&input.sql);
        text.push_str("\n---\n");
        match got {
            Ok(sql) => text.push_str(&sql),
            Err(e) => text.push_str(&format!("ERROR: {e}")),
        }
        text.push('\n');
    }
    text
}

#[test]
fn snapshots() {
    let inputs = inputs();
    let dir = fixtures_dir().join("snapshots");
    let bless = std::env::var_os("SNAPSHOT_BLESS").is_some();
    // One thread per target: the files are independent, so the result does not depend on order.
    let texts: Vec<(TargetDialect, String)> = std::thread::scope(|scope| {
        let handles: Vec<_> = TargetDialect::all()
            .iter()
            .map(|target| {
                let inputs = &inputs;
                scope.spawn(move || (*target, snapshot(*target, inputs)))
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut changed = Vec::new();
    for (target, text) in texts {
        let path = dir.join(format!("{}.txt", target.name().replace(' ', "_")));
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        if old == text {
            continue;
        }
        if bless {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&path, &text).unwrap();
            continue;
        }
        // Every differing entry, so a CI log is enough to review (and re-bless) a change.
        let entries: Vec<String> = old
            .split("\n===")
            .zip(text.split("\n==="))
            .filter(|(a, b)| a != b)
            .map(|(a, b)| format!("  snapshot:\n==={a}\n  now:\n==={b}"))
            .collect();
        let entries = if entries.is_empty() {
            "  (entries added or removed)".to_string()
        } else {
            entries.join("\n")
        };
        changed.push(format!("{}:\n{entries}", path.display()));
    }
    assert!(
        changed.is_empty(),
        "translation output differs from the snapshot (re-bless with SNAPSHOT_BLESS=1 if \
         intended):\n{}",
        changed.join("\n")
    );
}
