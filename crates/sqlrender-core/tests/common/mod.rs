#![allow(dead_code)]

pub mod cli_exec;
pub mod exec;
pub mod hana;
pub mod hana_corpus;
pub mod probe;

use serde::de::DeserializeOwned;
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize)]
pub struct Fixture<T> {
    pub source_commit: String,
    pub session_id: String,
    pub cases: Vec<T>,
}

/// Root of the repository fixtures directory.
pub fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

pub fn load<T: DeserializeOwned>(path: impl AsRef<Path>) -> Fixture<T> {
    let path = path.as_ref();
    let full = if path.is_absolute() {
        path.to_path_buf()
    } else {
        fixtures_dir().join(path)
    };
    let text = std::fs::read_to_string(&full).unwrap_or_else(|e| panic!("read {full:?}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {full:?}: {e}"))
}

/// SqlRender's R `expect_equal_ignore_spaces`: in both strings every char matched by
/// `[;()'+-/|*\n]` is surrounded by spaces, runs of spaces collapse to one, then the
/// strings are compared exactly (no trim, case-sensitive).
///
/// In that regex bracket expression `+-/` is a RANGE from '+' to '/', so the class is
/// `; ( ) ' + , - . / | * \n`.
pub fn ignore_spaces(a: &str, b: &str) -> bool {
    fn norm(s: &str) -> String {
        let mut spaced = String::new();
        for c in s.chars() {
            if matches!(c, ';' | '(' | ')' | '\'' | '+'..='/' | '|' | '*' | '\n') {
                spaced.push(' ');
                spaced.push(c);
                spaced.push(' ');
            } else {
                spaced.push(c);
            }
        }
        let mut out = String::new();
        let mut prev_space = false;
        for c in spaced.chars() {
            if c == ' ' {
                if !prev_space {
                    out.push(c);
                }
                prev_space = true;
            } else {
                out.push(c);
                prev_space = false;
            }
        }
        out
    }
    norm(a) == norm(b)
}

/// The prefixes a reason in `fixtures/sqlrender/known_failures.toml` starts with (documented at
/// the top of that file). Only [`GATE_PREFIX`] counts toward the gate.
pub const REASON_PREFIXES: [&str; 4] = [
    "upstream:",
    "invalid input:",
    "accepted difference:",
    "deliberate difference:",
];

/// The reason prefix of the known failures that count toward the gate: our output is wrong or
/// missing. Invalid inputs, accepted (equivalent) spellings and deliberate differences (where
/// SqlRender's output is wrong) do not count.
pub const GATE_PREFIX: &str = "upstream:";

/// The gate: at most this share of a supported target's cases in a suite may be counted
/// known failures.
pub const GATE_MAX_SHARE: f64 = 0.05;

/// The `[<section>]` table of a known-failure file; empty if the file or section is missing.
fn known_entries(section: &str, known: &Path) -> toml::Table {
    let table: toml::Table = match std::fs::read_to_string(known) {
        Ok(text) => text
            .parse()
            .unwrap_or_else(|e| panic!("parse {known:?}: {e}")),
        Err(_) => toml::Table::new(),
    };
    match table.get(section) {
        Some(toml::Value::Table(t)) => t.clone(),
        Some(_) => panic!("[{section}] in {known:?} must be a table"),
        None => toml::Table::new(),
    }
}

fn reason_of(entry: &toml::Value) -> &str {
    entry.get("reason").and_then(|r| r.as_str()).unwrap_or("")
}

/// [`ratchet`] for SqlRender's suites, with two more checks: every reason starts with one of
/// [`REASON_PREFIXES`], and the gate holds (per dialect, at most [`GATE_MAX_SHARE`] of its
/// cases are known failures whose reason starts with [`GATE_PREFIX`]). `results` holds each
/// case's id, dialect and outcome. Returns `(dialect, counted, cases)` per dialect, sorted.
pub fn ratchet_gated(
    section: &str,
    results: &[(String, String, bool)],
    known: &Path,
) -> Vec<(String, usize, usize)> {
    let plain: Vec<(String, bool)> = results
        .iter()
        .map(|(id, _, ok)| (id.clone(), *ok))
        .collect();
    ratchet(section, &plain, known);
    let entries = known_entries(section, known);
    let unprefixed: Vec<String> = entries
        .iter()
        .filter(|(_, e)| !REASON_PREFIXES.iter().any(|p| reason_of(e).starts_with(p)))
        .map(|(id, _)| id.clone())
        .collect();
    assert!(
        unprefixed.is_empty(),
        "[{section}] reasons must start with one of {REASON_PREFIXES:?}: {unprefixed:?}"
    );
    let mut per: std::collections::BTreeMap<String, (usize, usize)> = Default::default();
    for (id, dialect, _) in results {
        let slot = per.entry(dialect.clone()).or_default();
        slot.1 += 1;
        if entries
            .get(id)
            .is_some_and(|e| reason_of(e).starts_with(GATE_PREFIX))
        {
            slot.0 += 1;
        }
    }
    let counts: Vec<(String, usize, usize)> =
        per.into_iter().map(|(d, (c, n))| (d, c, n)).collect();
    let over: Vec<String> = counts
        .iter()
        .filter(|(_, c, n)| *c as f64 > GATE_MAX_SHARE * *n as f64)
        .map(|(d, c, n)| format!("{d}: {c} / {n}"))
        .collect();
    assert!(
        over.is_empty(),
        "[{section}] gate: more than {}% of cases are `{GATE_PREFIX}` known failures: {over:?}",
        GATE_MAX_SHARE * 100.0
    );
    counts
}

/// Known-failure ratchet. `known` is a TOML file of `[<section>]` tables mapping case id to
/// `{ reason = "..." }`; a missing file or section means no known failures.
/// Panics if a failing case is not listed, if a listed case passes ("remove <id>"), or if a
/// listed entry has no non-empty `reason`.
pub fn ratchet(section: &str, results: &[(String, bool)], known: &Path) {
    let entries = known_entries(section, known);
    for (id, entry) in &entries {
        if reason_of(entry).trim().is_empty() {
            panic!("known failure {id} in [{section}] has no reason");
        }
    }
    let mut problems = Vec::new();
    for (id, ok) in results {
        let listed = entries.contains_key(id);
        if !ok && !listed {
            problems.push(format!("FAIL {id}: not in known failures"));
        } else if *ok && listed {
            problems.push(format!("remove {id} from known failures: it passes now"));
        }
    }
    if !problems.is_empty() {
        panic!("[{section}] ratchet violations:\n{}", problems.join("\n"));
    }
}
