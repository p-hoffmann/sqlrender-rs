//! Every pair override names probes that exist, and their expectations fit its rule: a
//! `Decline` override's probes are all declined, an `AllowOnly` one's agree and are declined in
//! part, an `AcceptedDifference` one's all agree.
#![cfg(any(feature = "sqlrender", feature = "duckdb-to-hana"))]

use std::collections::HashMap;
use std::path::PathBuf;

use sqlrender_core::engine::{OverrideKind, OverrideProbes, __override_kinds, __overrides};

/// Each probe of `fixtures/duckdb_to_hana/probes.jsonl`: its id, SQL and expectation.
fn probes() -> Vec<(String, String, String)> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/duckdb_to_hana/probes.jsonl");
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
