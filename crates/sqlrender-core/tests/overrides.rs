//! Every pair override names probes that exist, and their expectations fit its rule: a
//! `Decline` override's probes are all declined, an `AllowOnly` one's agree and are declined in
//! part, an `AcceptedDifference` one's all agree.
#![cfg(any(feature = "sqlrender", feature = "duckdb-to-hana"))]

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use sqlrender_core::engine::{OverrideKind, OverrideProbes, __override_kinds, __overrides};

/// Each DuckDB → HANA probe: its id, SQL and expectation (`agrees`, `unsupported`,
/// `hana-error` or `not-admitted`). From the neutral probes (`fixtures/probes/probes.jsonl`
/// with `expect/duckdb-hana.toml`) once the probe harness has them, else from
/// `fixtures/duckdb_to_hana/probes.jsonl`.
fn probes() -> Vec<(String, String, String)> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let neutral = root.join("probes/probes.jsonl");
    if neutral.exists() {
        return neutral_probes(&neutral, &root.join("probes/expect/duckdb-hana.toml"));
    }
    let path = root.join("duckdb_to_hana/probes.jsonl");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let v: serde_json::Value = serde_json::from_str(l).expect("a probe");
            let field = |k: &str| {
                v[k].as_str()
                    .unwrap_or_else(|| panic!("probe without {k}: {l}"))
                    .to_string()
            };
            (field("id"), field("sql"), field("expect"))
        })
        .collect()
}

/// The neutral probes with the DuckDB → HANA expectations: a probe in no section agrees.
fn neutral_probes(path: &Path, expect: &Path) -> Vec<(String, String, String)> {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let expect = std::fs::read_to_string(expect).unwrap_or_else(|e| panic!("{expect:?}: {e}"));
    let expect: toml::Table = expect.parse().unwrap_or_else(|e| panic!("{e}"));
    let in_section = |section: &str, id: &str| {
        expect
            .get(section)
            .and_then(|s| s.as_table())
            .is_some_and(|s| s.contains_key(id))
    };
    // `[not-admitted]` lists its probes as `ids = [...]`.
    let not_admitted = |id: &str| {
        expect
            .get("not-admitted")
            .and_then(|s| s.get("ids"))
            .and_then(|ids| ids.as_array())
            .is_some_and(|ids| ids.iter().any(|i| i.as_str() == Some(id)))
    };
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let v: serde_json::Value = serde_json::from_str(l).expect("a probe");
            let id = v["id"]
                .as_str()
                .unwrap_or_else(|| panic!("probe without id: {l}"));
            // DuckDB's spelling where the probe has one, else the neutral SQL.
            let sql = v["sql_by"]["duckdb"]
                .as_str()
                .or_else(|| v["sql"].as_str())
                .unwrap_or_else(|| panic!("probe without sql: {l}"));
            let label = if in_section("unsupported", id) {
                "unsupported"
            } else if in_section("target-error", id) {
                "hana-error"
            } else if not_admitted(id) {
                "not-admitted"
            } else {
                "agrees"
            };
            (id.to_string(), sql.to_string(), label.to_string())
        })
        .collect()
}

#[test]
fn every_override_names_existing_probes() {
    let probes = probes();
    let by_id: HashMap<&str, &str> = probes
        .iter()
        .map(|(id, _, expect)| (id.as_str(), expect.as_str()))
        .collect();
    let kinds: HashMap<&str, OverrideKind> = __override_kinds().into_iter().collect();
    let overrides = __overrides();
    assert!(!overrides.is_empty());
    for (id, named) in overrides {
        let expects: Vec<&str> = match &named {
            OverrideProbes::Ids(ids) => {
                assert!(!ids.is_empty(), "{id}: no probes");
                ids.iter()
                    .map(|p| {
                        *by_id
                            .get(p)
                            .unwrap_or_else(|| panic!("{id}: probe {p} does not exist"))
                    })
                    .collect()
            }
            OverrideProbes::SqlContains(text) => probes
                .iter()
                .filter(|(_, sql, _)| sql.contains(text))
                .map(|(_, _, expect)| expect.as_str())
                .collect(),
        };
        assert!(!expects.is_empty(), "{id}: {named:?} names no probe");
        let agrees = expects.iter().filter(|e| **e == "agrees").count();
        let declined = expects.iter().filter(|e| **e == "unsupported").count();
        match kinds.get(id).unwrap_or_else(|| panic!("{id}: no kind")) {
            OverrideKind::Decline => {
                assert_eq!(declined, expects.len(), "{id}: {expects:?}")
            }
            OverrideKind::AllowOnly => {
                assert!(agrees >= 1 && declined >= 1, "{id}: {expects:?}")
            }
            OverrideKind::AcceptedDifference => {
                assert_eq!(agrees, expects.len(), "{id}: {expects:?}")
            }
        }
    }
}
