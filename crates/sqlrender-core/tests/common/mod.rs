#![allow(dead_code)]

pub mod exec;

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

/// Known-failure ratchet. `known` is a TOML file of `[<section>]` tables mapping case id to
/// `{ reason = "..." }`; a missing file or section means no known failures.
/// Panics if a failing case is not listed, if a listed case passes ("remove <id>"), or if a
/// listed entry has no non-empty `reason`.
pub fn ratchet(section: &str, results: &[(String, bool)], known: &Path) {
    let table: toml::Table = match std::fs::read_to_string(known) {
        Ok(text) => text
            .parse()
            .unwrap_or_else(|e| panic!("parse {known:?}: {e}")),
        Err(_) => toml::Table::new(),
    };
    let entries = match table.get(section) {
        Some(toml::Value::Table(t)) => t.clone(),
        Some(_) => panic!("[{section}] in {known:?} must be a table"),
        None => toml::Table::new(),
    };
    for (id, entry) in &entries {
        let reason = entry.get("reason").and_then(|r| r.as_str()).unwrap_or("");
        if reason.trim().is_empty() {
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
