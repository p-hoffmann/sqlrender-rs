//! The structure of the crate's sources.

use std::path::Path;

/// The Exact walker (`src/ast/exact/`) is generic: no code line names an engine or a dialect.
/// What an engine does is data (`engine/semantics/*`, `engine/overrides.rs`), read through the
/// pair's rules. Comments may name engines.
#[test]
fn walker_names_no_engine() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ast/exact");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{dir:?}: {e}"))
        .map(|entry| entry.expect("a directory entry").path())
        .filter(|p| p.extension().is_some_and(|x| x == "rs"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "{dir:?} has no .rs file");
    let mut found = Vec::new();
    for path in &files {
        let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        for (i, line) in text.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            let lower = line.to_lowercase();
            for word in ["hana", "duckdb", "postgres", "tsql", "dialecttype::"] {
                if lower.contains(word) {
                    found.push(format!(
                        "{}:{}: {word}: {}",
                        path.display(),
                        i + 1,
                        line.trim()
                    ));
                }
            }
        }
    }
    assert!(
        found.is_empty(),
        "engine names in the walker:\n{}",
        found.join("\n")
    );
}
